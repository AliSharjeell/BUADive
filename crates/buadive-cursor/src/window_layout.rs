//! Placing windows: halves and quarters of a screen, side by side, and other monitors.
//! One native call, instead of drags or Win+arrow presses whose result depends on where
//! the window already was.

use anyhow::{bail, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    fn right(self) -> i32 {
        self.left + self.width
    }

    fn bottom(self) -> i32 {
        self.top + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
    Full,
}

impl Side {
    pub fn parse(text: &str) -> Option<Self> {
        let key: String = text.to_ascii_lowercase().chars().filter(char::is_ascii_alphabetic).collect();
        Some(match key.as_str() {
            "left" | "lefthalf" => Self::Left,
            "right" | "righthalf" => Self::Right,
            "top" | "up" | "tophalf" => Self::Top,
            "bottom" | "down" | "bottomhalf" => Self::Bottom,
            "topleft" | "upperleft" => Self::TopLeft,
            "topright" | "upperright" => Self::TopRight,
            "bottomleft" | "lowerleft" => Self::BottomLeft,
            "bottomright" | "lowerright" => Self::BottomRight,
            "center" | "centre" | "middle" => Self::Center,
            "full" | "fullscreen" | "maximize" => Self::Full,
            _ => return None,
        })
    }

    /// Where a window ends up, for the reply: "on the left half".
    pub fn place_name(self) -> &'static str {
        match self {
            Self::Left => "on the left half",
            Self::Right => "on the right half",
            Self::Top => "on the top half",
            Self::Bottom => "on the bottom half",
            Self::TopLeft => "in the top left corner",
            Self::TopRight => "in the top right corner",
            Self::BottomLeft => "in the bottom left corner",
            Self::BottomRight => "in the bottom right corner",
            Self::Center => "in the center",
            Self::Full => "full screen",
        }
    }

    /// The part of the work area this side covers.
    pub fn of(self, work: Area) -> Area {
        let (half_w, half_h) = (work.width / 2, work.height / 2);
        let area = |x: i32, y: i32, width: i32, height: i32| Area { left: work.left + x, top: work.top + y, width, height };
        let (rest_w, rest_h) = (work.width - half_w, work.height - half_h);
        match self {
            Self::Left => area(0, 0, half_w, work.height),
            Self::Right => area(half_w, 0, rest_w, work.height),
            Self::Top => area(0, 0, work.width, half_h),
            Self::Bottom => area(0, half_h, work.width, rest_h),
            Self::TopLeft => area(0, 0, half_w, half_h),
            Self::TopRight => area(half_w, 0, rest_w, half_h),
            Self::BottomLeft => area(0, half_h, half_w, rest_h),
            Self::BottomRight => area(half_w, half_h, rest_w, rest_h),
            Self::Center => {
                let (width, height) = (work.width * 2 / 3, work.height * 5 / 6);
                area((work.width - width) / 2, (work.height - height) / 2, width, height)
            }
            Self::Full => work,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    SideBySide,
    Stacked,
    Grid,
}

impl Layout {
    pub fn parse(text: &str) -> Self {
        let text = text.to_ascii_lowercase();
        if text.starts_with("stack") || text.starts_with("row") || text.starts_with("top") {
            Self::Stacked
        } else if text.starts_with("grid") || text.starts_with("quad") {
            Self::Grid
        } else {
            Self::SideBySide
        }
    }
}

/// `count` equal tiles of the work area; a short last row of a grid is widened to fill it.
pub fn tiles(work: Area, count: usize, layout: Layout) -> Vec<Area> {
    let count = count.max(1);
    let cols = match layout {
        Layout::SideBySide => count,
        Layout::Stacked => 1,
        Layout::Grid => (count as f64).sqrt().ceil() as usize,
    };
    let rows = count.div_ceil(cols);
    (0..count)
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            let in_row = (count - row * cols).min(cols) as i32;
            let (col, row, rows) = (col as i32, row as i32, rows as i32);
            let left = work.left + work.width * col / in_row;
            let top = work.top + work.height * row / rows;
            Area {
                left,
                top,
                width: work.left + work.width * (col + 1) / in_row - left,
                height: work.top + work.height * (row + 1) / rows - top,
            }
        })
        .collect()
}

/// Where a window on one screen belongs on another: the same place and share of the screen.
pub fn carried(window: Area, from: Area, to: Area) -> Area {
    let scale = |value: i32, old: i32, new: i32| (value as i64 * new as i64 / old.max(1) as i64) as i32;
    let width = scale(window.width, from.width, to.width).clamp(1, to.width.max(1));
    let height = scale(window.height, from.height, to.height).clamp(1, to.height.max(1));
    let left = to.left + scale(window.left - from.left, from.width, to.width);
    let top = to.top + scale(window.top - from.top, from.height, to.height);
    Area {
        left: left.clamp(to.left, to.right() - width),
        top: top.clamp(to.top, to.bottom() - height),
        width,
        height,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Monitor {
    Next,
    Previous,
    /// Counted from 1, left to right.
    Number(usize),
}

impl Monitor {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        if let Ok(number) = text.parse::<usize>() {
            return (number >= 1).then_some(Self::Number(number));
        }
        match text.as_str() {
            "next" | "other" | "second" | "another" => Some(Self::Next),
            "previous" | "prev" => Some(Self::Previous),
            "first" | "primary" | "main" => Some(Self::Number(1)),
            _ => None,
        }
    }

    fn pick(self, current: usize, count: usize) -> Result<usize> {
        if count < 2 && !matches!(self, Self::Number(1)) {
            bail!("only one monitor is connected");
        }
        Ok(match self {
            Self::Next => (current + 1) % count,
            Self::Previous => (current + count - 1) % count,
            Self::Number(n) if n <= count => n - 1,
            Self::Number(n) => bail!("there is no monitor {n}; {count} are connected"),
        })
    }
}

#[cfg(windows)]
#[path = "window_layout/windows.rs"]
mod platform;

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn snap(_: isize, _: Option<Side>, _: Option<Monitor>) -> Result<String> {
        bail!("window placement is only available on Windows for now")
    }
    pub fn arrange(_: &[isize], _: Layout, _: Option<Monitor>) -> Result<String> {
        bail!("window placement is only available on Windows for now")
    }
}

/// Moves a window to a side of a monitor. Without a side it keeps its place and size.
pub fn snap_window(window: isize, side: Option<Side>, monitor: Option<Monitor>) -> Result<String> {
    platform::snap(window, side, monitor)
}

/// Tiles several windows over one monitor, the first one's by default.
pub fn arrange_windows(windows: &[isize], layout: Layout, monitor: Option<Monitor>) -> Result<String> {
    platform::arrange(windows, layout, monitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Area = Area { left: 0, top: 0, width: 1921, height: 1041 };

    #[test]
    fn halves_and_quarters_cover_the_screen() {
        let (left, right) = (Side::Left.of(WORK), Side::Right.of(WORK));
        assert_eq!((left.right(), right.right()), (right.left, WORK.width));
        let quarters = [Side::TopLeft, Side::TopRight, Side::BottomLeft, Side::BottomRight].map(|s| s.of(WORK));
        assert_eq!(quarters.iter().map(|q| q.width as i64 * q.height as i64).sum::<i64>(), 1921 * 1041);
        assert_eq!(Side::parse("Top-Left"), Some(Side::TopLeft));
        assert_eq!(Side::parse("sideways"), None);
    }

    #[test]
    fn windows_are_tiled_without_gaps() {
        let columns = tiles(WORK, 2, Layout::SideBySide);
        assert_eq!(columns, [Side::Left.of(WORK), Side::Right.of(WORK)]);
        let grid = tiles(WORK, 3, Layout::Grid);
        assert_eq!(grid.len(), 3);
        assert_eq!((grid[2].width, grid[2].bottom()), (1921, 1041));
    }

    #[test]
    fn a_window_keeps_its_share_of_the_screen_on_another_monitor() {
        let from = Area { left: 0, top: 0, width: 3072, height: 1824 };
        let to = Area { left: -247, top: -1440, width: 2560, height: 1392 };
        let moved = carried(Area { left: 1536, top: 0, width: 1536, height: 1824 }, from, to);
        assert_eq!(moved, Area { left: 1033, top: -1440, width: 1280, height: 1392 });
        // A window hanging off the edge is brought inside.
        let moved = carried(Area { left: 2900, top: 1700, width: 800, height: 600 }, from, to);
        assert!(moved.right() <= to.right() && moved.bottom() <= to.bottom(), "{moved:?}");
    }

    #[test]
    fn monitors_are_picked_by_name_or_number() {
        assert_eq!(Monitor::parse("other"), Some(Monitor::Next));
        assert_eq!(Monitor::parse("2"), Some(Monitor::Number(2)));
        assert_eq!(Monitor::Next.pick(1, 2).unwrap(), 0);
        assert_eq!(Monitor::Previous.pick(0, 3).unwrap(), 2);
        assert!(Monitor::Number(3).pick(0, 2).is_err());
        assert!(Monitor::Next.pick(0, 1).is_err());
    }
}
