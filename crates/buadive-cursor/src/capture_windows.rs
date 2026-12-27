//! GDI backend for screenshots and visual change detection.
use crate::screenshot::ScreenshotScope;
use anyhow::{anyhow, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, SetBrushOrgEx, SetStretchBltMode,
    StretchBlt, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, HALFTONE, HDC,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsIconic, SM_CXSCREEN, SM_CYSCREEN,
};

/// PW_RENDERFULLCONTENT (Windows 8.1+): fallback for occluded/off-screen windows.
const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> i32;
}

pub(crate) fn resolve_scope_bounds(scope: ScreenshotScope) -> (Option<HWND>, i32, i32, i32, i32) {
    unsafe {
        match scope {
            ScreenshotScope::Window => {
                let fg = GetForegroundWindow();
                let mut r = RECT::default();
                if !fg.0.is_null()
                    && GetWindowRect(fg, &mut r).is_ok()
                    && (r.right - r.left) > 40
                    && (r.bottom - r.top) > 40
                {
                    (Some(fg), r.left, r.top, r.right - r.left, r.bottom - r.top)
                } else {
                    (
                        None,
                        0,
                        0,
                        GetSystemMetrics(SM_CXSCREEN),
                        GetSystemMetrics(SM_CYSCREEN),
                    )
                }
            }
            ScreenshotScope::Screen => {
                let fg = GetForegroundWindow();
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !fg.0.is_null()
                    && GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi)
                        .as_bool()
                {
                    let r = mi.rcMonitor;
                    (None, r.left, r.top, r.right - r.left, r.bottom - r.top)
                } else {
                    (
                        None,
                        0,
                        0,
                        GetSystemMetrics(SM_CXSCREEN),
                        GetSystemMetrics(SM_CYSCREEN),
                    )
                }
            }
            ScreenshotScope::Region {
                left,
                top,
                width,
                height,
            } => (None, left, top, width.max(1), height.max(1)),
        }
    }
}

/// Hardware/GDI downscale directly from the DWM desktop DC into a compact `out_w x out_h` DIB.
/// Falls back to `PrintWindow` + `StretchBlt` only if the window is minimized or desktop capture fails.
pub(crate) fn capture_scaled_bgra(
    target_hwnd: Option<HWND>,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    out_w: i32,
    out_h: i32,
) -> Result<Vec<u8>> {
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(anyhow!("GetDC(None) failed"));
        }
        let dst_dc = CreateCompatibleDC(screen_dc);
        let dst_bmp = CreateCompatibleBitmap(screen_dc, out_w, out_h);
        if dst_dc.is_invalid() || dst_bmp.is_invalid() {
            if !dst_bmp.is_invalid() {
                let _ = DeleteObject(dst_bmp);
            }
            if !dst_dc.is_invalid() {
                let _ = DeleteDC(dst_dc);
            }
            ReleaseDC(None, screen_dc);
            return Err(anyhow!("failed to allocate compact GDI target bitmap"));
        }

        let old_dst = SelectObject(dst_dc, dst_bmp);
        // Use COLORONCOLOR for tiny ultra-fast resolutions (<= 240p) and HALFTONE for crisp text (>= 360p)
        if out_h <= 240 {
            SetStretchBltMode(dst_dc, COLORONCOLOR);
        } else {
            SetStretchBltMode(dst_dc, HALFTONE);
            let _ = SetBrushOrgEx(dst_dc, 0, 0, None);
        }

        let mut captured = false;
        let is_minimized = target_hwnd.is_some_and(|h| IsIconic(h).as_bool());

        // Fast primary path: direct DWM desktop StretchBlt straight into the tiny target DIB!
        // Works for Chromium, Electron, WinUI 3, UWP, AND OpenGL/Vulkan 3D viewports (Blender)!
        if !is_minimized {
            captured = StretchBlt(
                dst_dc,
                0,
                0,
                out_w,
                out_h,
                screen_dc,
                left,
                top,
                width,
                height,
                SRCCOPY,
            )
            .as_bool();
        }

        // Fallback via PrintWindow -> StretchBlt if desktop capture failed or window was iconic
        if !captured {
            if let Some(hwnd) = target_hwnd {
                let src_dc = CreateCompatibleDC(screen_dc);
                let src_bmp = CreateCompatibleBitmap(screen_dc, width, height);
                if !src_dc.is_invalid() && !src_bmp.is_invalid() {
                    let old_src = SelectObject(src_dc, src_bmp);
                    if PrintWindow(hwnd, src_dc, PW_RENDERFULLCONTENT) != 0 {
                        captured = StretchBlt(
                            dst_dc, 0, 0, out_w, out_h, src_dc, 0, 0, width, height, SRCCOPY,
                        )
                        .as_bool();
                    }
                    let _ = SelectObject(src_dc, old_src);
                }
                if !src_bmp.is_invalid() {
                    let _ = DeleteObject(src_bmp);
                }
                if !src_dc.is_invalid() {
                    let _ = DeleteDC(src_dc);
                }
            }
        }

        // Final safety fallback via BitBlt if StretchBlt wasn't supported on an exotic display driver
        if !captured && out_w == width && out_h == height {
            captured = BitBlt(dst_dc, 0, 0, width, height, screen_dc, left, top, SRCCOPY).is_ok();
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: out_w,
                biHeight: -out_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut pixels = vec![0u8; (out_w * out_h * 4) as usize];
        let lines = if captured {
            GetDIBits(
                dst_dc,
                dst_bmp,
                0,
                out_h as u32,
                Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        let _ = SelectObject(dst_dc, old_dst);
        let _ = DeleteObject(dst_bmp);
        let _ = DeleteDC(dst_dc);
        ReleaseDC(None, screen_dc);

        if !captured || lines == 0 {
            return Err(anyhow!("StretchBlt / PrintWindow / GetDIBits capture failed"));
        }
        Ok(pixels)
    }
}

/// Raw handle of the foreground window, or `prefer_hwnd` when there is none.
pub(crate) fn foreground_handle(prefer_hwnd: Option<isize>) -> isize {
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            fg.0 as isize
        } else {
            prefer_hwnd.unwrap_or(0)
        }
    }
}

/// Window to watch for visual changes with its bounds, falling back to the primary screen.
pub(crate) fn watch_target(prefer_hwnd: Option<isize>) -> (Option<HWND>, isize, i32, i32, i32, i32) {
    unsafe {
        let fg = GetForegroundWindow();
        let chosen = if !fg.0.is_null() {
            fg
        } else if let Some(raw) = prefer_hwnd.filter(|&h| h != 0) {
            HWND(raw as *mut _)
        } else {
            HWND(std::ptr::null_mut())
        };
        let mut r = RECT::default();
        if !chosen.0.is_null()
            && GetWindowRect(chosen, &mut r).is_ok()
            && (r.right - r.left) > 40
            && (r.bottom - r.top) > 40
        {
            (
                Some(chosen),
                chosen.0 as isize,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
            )
        } else {
            (
                None,
                0,
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            )
        }
    }
}
