//! Screen capture scaled into a small BGRA buffer.
use crate::cf::{CFTypeRef, Cf, symbol};
use crate::panel;
use crate::{CGPoint, CGRect, CGSize, screen_capture_granted};
use anyhow::{Result, anyhow, bail};
use std::ffi::c_void;

const ON_SCREEN: u32 = 1;
// kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little: bytes are B, G, R, A.
const BGRA: u32 = 2 | (2 << 12);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreate(options: u32, relative_to: u32) -> CFTypeRef;
    fn CGColorSpaceCreateDeviceRGB() -> CFTypeRef;
    fn CGBitmapContextCreate(
        data: *mut c_void, w: usize, h: usize, bits: usize, stride: usize, space: CFTypeRef, info: u32,
    ) -> CFTypeRef;
    fn CGContextSetInterpolationQuality(ctx: CFTypeRef, quality: i32);
    fn CGContextDrawImage(ctx: CFTypeRef, rect: CGRect, image: CFTypeRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFArrayCreate(a: CFTypeRef, v: *const CFTypeRef, n: isize, cb: *const c_void) -> CFTypeRef;
}

/// Captures without the agent's own cursor, highlights and notch, which would hide the app and
/// look like a change on screen. `None` when no overlay is showing.
fn without_overlays(region: CGRect) -> Option<Cf> {
    type FromArray = unsafe extern "C" fn(CGRect, CFTypeRef, u32) -> CFTypeRef;
    let overlays = panel::visible_numbers();
    let raw = symbol("CGWindowListCreateImageFromArray");
    if overlays.is_empty() || raw.is_null() {
        return None;
    }
    unsafe {
        // Both lists hold bare window numbers rather than objects.
        let all = Cf::owned(CGWindowListCreate(ON_SCREEN, 0))?;
        let keep: Vec<CFTypeRef> = (0..CFArrayGetCount(all.as_ptr()))
            .map(|i| CFArrayGetValueAtIndex(all.as_ptr(), i))
            .filter(|id| !overlays.contains(&(*id as usize)))
            .collect();
        let list = Cf::owned(CFArrayCreate(std::ptr::null(), keep.as_ptr(), keep.len() as isize, std::ptr::null()))?;
        let create: FromArray = std::mem::transmute(raw);
        Cf::owned(create(region, list.as_ptr(), 0))
    }
}

/// Composites everything visible in `region` and scales it to `out_w` x `out_h`.
pub fn region_bgra(region: CGRect, out_w: usize, out_h: usize) -> Result<Vec<u8>> {
    // Hidden from the SDK in favour of ScreenCaptureKit, which cannot serve 30 Hz one-shot polling.
    type Create = unsafe extern "C" fn(CGRect, u32, u32, u32) -> CFTypeRef;
    if !screen_capture_granted() {
        bail!(crate::permission_help("Screen & System Audio Recording"));
    }
    let raw = symbol("CGWindowListCreateImage");
    if raw.is_null() {
        bail!("this macOS version no longer provides CGWindowListCreateImage");
    }
    let mut pixels = vec![0u8; out_w * out_h * 4];
    unsafe {
        let create: Create = std::mem::transmute(raw);
        let image = without_overlays(region).or_else(|| Cf::owned(create(region, ON_SCREEN, 0, 0)))
            .ok_or_else(|| anyhow!("macOS returned no image for the capture region"))?;
        let space = Cf::owned(CGColorSpaceCreateDeviceRGB()).ok_or_else(|| anyhow!("no RGB color space"))?;
        let ctx = Cf::owned(CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(), out_w, out_h, 8, out_w * 4, space.as_ptr(), BGRA,
        ))
        .ok_or_else(|| anyhow!("could not allocate a {out_w}x{out_h} capture buffer"))?;
        const LOW: i32 = 2;
        const HIGH: i32 = 3;
        CGContextSetInterpolationQuality(ctx.as_ptr(), if out_h <= 240 { LOW } else { HIGH });
        let size = CGSize { width: out_w as f64, height: out_h as f64 };
        CGContextDrawImage(ctx.as_ptr(), CGRect { origin: CGPoint::default(), size }, image.as_ptr());
    }
    Ok(pixels)
}
