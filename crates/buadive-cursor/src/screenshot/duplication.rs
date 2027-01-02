//! Screen capture through Desktop Duplication: the GPU copies the part wanted into memory the
//! CPU can read, and only the pixels of the smaller picture are read from it.

use anyhow::{bail, Context, Result};
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};

/// `(left, top, width, height)` in physical desktop pixels.
type Region = (i32, i32, i32, i32);

pub(super) struct Duplicator {
    context: ID3D11DeviceContext,
    screen: IDXGIOutputDuplication,
    desktop: RECT,
    region: Region,
    /// The part of the region on the display. A maximized window's rect overhangs it.
    seen: RECT,
    /// The region as the GPU last copied it.
    staging: ID3D11Texture2D,
    copied: bool,
}

// The D3D11 device and its objects may be used from any thread, one at a time: `&mut self` does that.
unsafe impl Send for Duplicator {}

impl Duplicator {
    pub(super) fn region(&self) -> Region {
        self.region
    }

    pub(super) fn new(region: Region) -> Result<Self> {
        let (left, top, width, height) = region;
        anyhow::ensure!(width > 0 && height > 0, "empty region");
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
                for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
                    let desc = output.GetDesc()?;
                    let desktop = desc.DesktopCoordinates;
                    let seen = RECT {
                        left: left.max(desktop.left),
                        top: top.max(desktop.top),
                        right: (left + width).min(desktop.right),
                        bottom: (top + height).min(desktop.bottom),
                    };
                    // Nearly all of it: a window across two displays is left to GDI.
                    let area = (seen.right - seen.left).max(0) as i64 * (seen.bottom - seen.top).max(0) as i64;
                    if area * 10 < width as i64 * height as i64 * 9 {
                        continue;
                    }
                    // A turned display hands out its picture unturned.
                    anyhow::ensure!(desc.Rotation.0 <= DXGI_MODE_ROTATION_IDENTITY.0, "the display is rotated");
                    let (mut device, mut context) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )?;
                    let device = device.context("no Direct3D device")?;
                    let screen = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                    let texture = D3D11_TEXTURE2D_DESC {
                        Width: width as u32,
                        Height: height as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    device.CreateTexture2D(&texture, None, Some(&mut staging))?;
                    return Ok(Self {
                        context: context.context("no Direct3D context")?,
                        screen,
                        desktop,
                        region,
                        seen,
                        staging: staging.context("no staging texture")?,
                        copied: false,
                    });
                }
            }
        }
        bail!("the region is not on one display")
    }

    /// The region scaled to `out_w` x `out_h` BGRA pixels without smoothing.
    pub(super) fn frame(&mut self, out_w: i32, out_h: i32) -> Result<Vec<u8>> {
        let (left, top, width, height) = self.region;
        let (width, height, out_w, out_h) = (width as usize, height as usize, out_w.max(0) as usize, out_h.max(0) as usize);
        self.update()?;
        // Off the display stays black, as GDI leaves it.
        let mut pixels = vec![0u8; out_w * out_h * 4];
        let across = (self.seen.left - left) as usize..(self.seen.right - left) as usize;
        let down = (self.seen.top - top) as usize..(self.seen.bottom - top) as usize;
        // The middle pixel of each square of the region that one output pixel stands for.
        let columns: Vec<Option<usize>> =
            (0..out_w).map(|x| Some((2 * x + 1) * width / (2 * out_w)).filter(|x| across.contains(x)).map(|x| x * 4)).collect();
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for (y, line) in pixels.chunks_exact_mut((out_w * 4).max(1)).enumerate() {
                let source = (2 * y + 1) * height / (2 * out_h);
                if !down.contains(&source) {
                    continue;
                }
                // Mapped rows are `RowPitch` apart and hold at least `width` pixels.
                let row = std::slice::from_raw_parts((mapped.pData as *const u8).add(source * mapped.RowPitch as usize), width * 4);
                for (pixel, column) in line.chunks_exact_mut(4).zip(&columns) {
                    if let Some(column) = *column {
                        pixel.copy_from_slice(&row[column..column + 4]);
                    }
                }
            }
            self.context.Unmap(&self.staging, 0);
        }
        Ok(pixels)
    }

    /// Copies the screen if it has changed since the last call.
    fn update(&mut self) -> Result<()> {
        let (seen, desktop) = (self.seen, self.desktop);
        let area = D3D11_BOX {
            left: (seen.left - desktop.left) as u32,
            top: (seen.top - desktop.top) as u32,
            front: 0,
            right: (seen.right - desktop.left) as u32,
            bottom: (seen.bottom - desktop.top) as u32,
            back: 1,
        };
        let (x, y) = ((seen.left - self.region.0) as u32, (seen.top - self.region.1) as u32);
        // Only the first copy is waited for; after it an unchanged screen is simply kept.
        for _ in 0..if self.copied { 1 } else { 4 } {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let wait = if self.copied { 0 } else { 50 };
            match unsafe { self.screen.AcquireNextFrame(wait, &mut info, &mut resource) } {
                Ok(()) => {
                    // A frame that only moved the pointer carries no new picture.
                    let copied = resource
                        .filter(|_| info.LastPresentTime != 0)
                        .map(|r| r.cast::<ID3D11Texture2D>())
                        .transpose()
                        .map(|texture| {
                            if let Some(texture) = texture {
                                unsafe {
                                    self.context.CopySubresourceRegion(&self.staging, 0, x, y, 0, &texture, 0, Some(&area));
                                }
                                self.copied = true;
                            }
                        });
                    unsafe { self.screen.ReleaseFrame()? };
                    copied?;
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(e) => return Err(e.into()),
            }
            if self.copied {
                return Ok(());
            }
        }
        bail!("no picture from the display yet")
    }
}
