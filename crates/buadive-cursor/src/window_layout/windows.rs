use super::{carried, tiles, Area, Layout, Monitor, Side};
use anyhow::{anyhow, Context, Result};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsWindow, IsZoomed, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE, SW_MAXIMIZE,
    SW_RESTORE,
};

fn area(r: RECT) -> Area {
    Area { left: r.left, top: r.top, width: r.right - r.left, height: r.bottom - r.top }
}

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let found = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
    found.push(monitor);
    true.into()
}

fn work_area(monitor: HMONITOR) -> Result<Area> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.ok().context("GetMonitorInfo failed")?;
    Ok(area(info.rcWork))
}

/// Each monitor's work area, left to right and then top to bottom.
fn monitors() -> Result<Vec<(HMONITOR, Area)>> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let data = LPARAM(&mut handles as *mut _ as isize);
    unsafe { EnumDisplayMonitors(None, None, Some(collect), data) }.ok().context("EnumDisplayMonitors failed")?;
    let mut list = handles.into_iter().map(|h| Ok((h, work_area(h)?))).collect::<Result<Vec<_>>>()?;
    list.sort_by_key(|(_, work)| (work.left, work.top));
    Ok(list)
}

fn handle(window: isize) -> Result<HWND> {
    let hwnd = HWND(window as *mut core::ffi::c_void);
    anyhow::ensure!(window != 0 && unsafe { IsWindow(hwnd) }.as_bool(), "that window has closed");
    Ok(hwnd)
}

fn current(hwnd: HWND, list: &[(HMONITOR, Area)]) -> usize {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    list.iter().position(|(m, _)| *m == monitor).unwrap_or(0)
}

/// The visible frame, without the invisible resize borders Windows adds around it.
fn frame(hwnd: HWND) -> Result<(Area, Area)> {
    let mut outer = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut outer) }.context("GetWindowRect failed")?;
    let mut seen = RECT::default();
    let visible = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut seen as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    Ok((area(outer), if visible.is_ok() { area(seen) } else { area(outer) }))
}

/// Gives the window's visible frame exactly `target`.
fn place(hwnd: HWND, target: Area) -> Result<()> {
    unsafe {
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }
    // Twice: crossing to a monitor with another scale resizes the window after the first move.
    for _ in 0..2 {
        let (outer, seen) = frame(hwnd)?;
        let x = target.left - (seen.left - outer.left);
        let y = target.top - (seen.top - outer.top);
        let width = target.width + (outer.width - seen.width);
        let height = target.height + (outer.height - seen.height);
        unsafe { SetWindowPos(hwnd, HWND_TOP, x, y, width, height, SWP_NOACTIVATE) }
            .map_err(|e| anyhow!("Windows would not move this window (is it running as administrator?): {e}"))?;
        if frame(hwnd)?.1 == target {
            break;
        }
    }
    Ok(())
}

pub fn snap(window: isize, side: Option<Side>, monitor: Option<Monitor>) -> Result<String> {
    let hwnd = handle(window)?;
    let list = monitors()?;
    let from = current(hwnd, &list);
    let to = monitor.map_or(Ok(from), |m| m.pick(from, list.len()))?;
    let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
    let work = list[to].1;
    let said = match side {
        Some(Side::Full) => "maximized".into(),
        Some(side) => format!("placed {}", side.place_name()),
        None => "moved".into(),
    };
    if side == Some(Side::Full) || (side.is_none() && maximized) {
        // Maximizing belongs to a monitor, so move there first.
        place(hwnd, Side::Center.of(work))?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
    } else {
        let target = match side {
            Some(side) => side.of(work),
            None => carried(frame(hwnd)?.1, list[from].1, work),
        };
        place(hwnd, target)?;
    }
    crate::focus_window_by_hwnd(window)?;
    Ok(format!("Window {said} on monitor {} of {}.", to + 1, list.len()))
}

pub fn arrange(windows: &[isize], layout: Layout, monitor: Option<Monitor>) -> Result<String> {
    let handles = windows.iter().map(|&w| handle(w)).collect::<Result<Vec<_>>>()?;
    let list = monitors()?;
    let from = handles.first().map_or(0, |&h| current(h, &list));
    let to = monitor.map_or(Ok(from), |m| m.pick(from, list.len()))?;
    for (&hwnd, target) in handles.iter().zip(tiles(list[to].1, handles.len(), layout)) {
        place(hwnd, target)?;
    }
    // Raise them in reverse, so the first one ends up focused.
    for &window in windows.iter().rev() {
        crate::focus_window_by_hwnd(window)?;
    }
    Ok(format!("Arranged {} windows on monitor {} of {}.", handles.len(), to + 1, list.len()))
}
