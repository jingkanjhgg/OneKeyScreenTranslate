//! Desktop duplication for one complete output. GDI remains the reference path.
use crate::vision::{Area, Frame, Line};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{
    core::Interface,
    Win32::{
        Foundation::{HMODULE, RECT},
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
};
struct Dup {
    area: Area,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    stage: Option<ID3D11Texture2D>,
    checked: bool,
}
struct Release<'a>(&'a IDXGIOutputDuplication);
impl Drop for Release<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}
impl Dup {
    unsafe fn new(area: Area) -> Option<Self> {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for card in 0..16 {
            let Ok(adapter) = factory.EnumAdapters1(card) else {
                break;
            };
            for i in 0..16 {
                let Ok(output) = adapter.EnumOutputs(i) else {
                    break;
                };
                let desc = output.GetDesc().ok()?;
                let r = desc.DesktopCoordinates;
                if (r.left, r.top, r.right - r.left, r.bottom - r.top) != area
                    || desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                {
                    continue;
                }
                let (mut device, mut ctx) = (None, None);
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )
                .ok()?;
                let (device, ctx) = (device?, ctx?);
                let dup = output
                    .cast::<IDXGIOutput1>()
                    .ok()?
                    .DuplicateOutput(&device)
                    .ok()?;
                return Some(Self {
                    area,
                    device,
                    ctx,
                    dup,
                    stage: None,
                    checked: false,
                });
            }
        }
        None
    }
    unsafe fn next(
        &mut self,
        previous: Option<&Arc<Frame>>,
    ) -> windows::core::Result<(Option<Frame>, Vec<Area>, i32)> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        if let Err(e) = self.dup.AcquireNextFrame(
            if previous.is_some() { 0 } else { 25 },
            &mut info,
            &mut resource,
        ) {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok((None, vec![], 0));
            }
            return Err(e);
        }
        let _release = Release(&self.dup);
        if info.LastPresentTime == 0 && previous.is_some() {
            return Ok((None, vec![], 0));
        }
        let mut changes = vec![];
        let mut offset = 0;
        let mut largest = 0;
        let size = info.TotalMetadataBufferSize;
        if size > 0 && size <= 256 * 1024 {
            let mut moves = vec![
                DXGI_OUTDUPL_MOVE_RECT::default();
                size as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1
            ];
            let mut needed = 0;
            self.dup
                .GetFrameMoveRects(size, moves.as_mut_ptr(), &mut needed)?;
            for m in moves
                .iter()
                .take(needed as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>())
            {
                let r = m.DestinationRect;
                let rect = (r.left, r.top, r.right - r.left, r.bottom - r.top);
                changes.push(rect);
                if rect.2 * rect.3 > largest && r.left == m.SourcePoint.x {
                    largest = rect.2 * rect.3;
                    offset = r.top - m.SourcePoint.y;
                }
            }
            let mut dirty = vec![RECT::default(); size as usize / size_of::<RECT>() + 1];
            self.dup
                .GetFrameDirtyRects(size, dirty.as_mut_ptr(), &mut needed)?;
            for r in dirty.iter().take(needed as usize / size_of::<RECT>()) {
                changes.push((r.left, r.top, r.right - r.left, r.bottom - r.top));
            }
        }
        if info.ProtectedContentMaskedOut.as_bool() {
            // Masked overlays can make the GPU image unreliable. Use change hints only.
            self.checked = false;
            return Ok((None, changes, offset));
        }
        let texture = resource
            .ok_or_else(windows::core::Error::from_win32)?
            .cast::<ID3D11Texture2D>()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let (_, _, w, h) = self.area;
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || desc.Width != w as u32
            || desc.Height != h as u32
        {
            return Err(windows::core::Error::from_win32());
        }
        if self.stage.is_none() {
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.MiscFlags = 0;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut self.stage))?;
        }
        let stage = self.stage.as_ref().unwrap();
        self.ctx.CopyResource(stage, &texture);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx.Map(stage, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let mut bytes = vec![0u8; (w * h * 4) as usize];
        for (y, dst) in bytes.chunks_exact_mut((w * 4) as usize).enumerate() {
            std::ptr::copy_nonoverlapping(
                map.pData.cast::<u8>().add(y * map.RowPitch as usize),
                dst.as_mut_ptr(),
                dst.len(),
            );
        }
        self.ctx.Unmap(stage, 0);
        Ok((
            Some(Frame {
                area: self.area,
                data: bytes,
            }),
            changes,
            offset,
        ))
    }
}
#[derive(Default)]
pub struct Capture {
    dx: Option<Dup>,
    retry: Option<Instant>,
    pub shift: i32,
    pub dirty: Vec<Area>,
    pub gpu_frames: u64,
    pub verified: bool,
}
impl Capture {
    pub fn frame(
        &mut self,
        area: Area,
        full: bool,
        previous: Option<&Arc<Frame>>,
        visible: &[Line],
    ) -> crate::Result<Arc<Frame>> {
        self.shift = 0;
        self.dirty.clear();
        let fallback = || Frame::grab(area).map(Arc::new);
        if !full || self.retry.is_some_and(|t| Instant::now() < t) {
            return fallback();
        }
        if self.dx.as_ref().is_none_or(|d| d.area != area) {
            self.dx = unsafe { Dup::new(area) };
            self.verified = false
        }
        if let Some(d) = &mut self.dx {
            match unsafe { d.next(previous) } {
                Ok((Some(frame), changes, shift)) => {
                    if !d.checked || (!visible.is_empty() && !self.verified) {
                        let reference = fallback()?;
                        // Even a correctly positioned overlay must not feed its translated
                        // pixels into OCR. Compare against the capture-excluded GDI image.
                        let mut n = 0;
                        let mut diff = 0;
                        for (p, q) in frame
                            .data
                            .chunks_exact(4)
                            .zip(reference.data.chunks_exact(4))
                            .step_by(397)
                        {
                            n += 1;
                            if p[..3] != q[..3] {
                                diff += 1
                            }
                        }
                        let contaminated = visible.iter().any(|b| {
                            let (x, y, w, h) = b.rect;
                            if x < 0 || y < 0 || x + w > area.2 || y + h > area.3 {
                                return true;
                            }
                            (y..y + h).step_by(2).any(|yy| {
                                let pos = ((area.2 * yy + x) * 4) as usize;
                                frame.data[pos..pos + 4 * w as usize]
                                    .chunks_exact(4)
                                    .zip(reference.data[pos..pos + 4 * w as usize].chunks_exact(4))
                                    .any(|(a, b)| a[..3] != b[..3])
                            })
                        });
                        if diff * 100 > n || contaminated {
                            self.dx = None;
                            self.retry = Some(Instant::now() + Duration::from_secs(30));
                            return Ok(reference);
                        }
                        d.checked = true;
                        self.verified = !visible.is_empty();
                    }
                    self.gpu_frames += 1;
                    self.dirty = changes;
                    self.shift = shift;
                    return Ok(Arc::new(frame));
                }
                Ok((None, _, _))
                    if previous.is_some() && d.checked && (self.verified || visible.is_empty()) =>
                {
                    return Ok(previous.unwrap().clone())
                }
                Ok((None, changes, shift)) => {
                    self.shift = shift;
                    if !changes.is_empty() {
                        self.dirty = changes;
                        self.gpu_frames += 1;
                    }
                    return fallback();
                }
                Err(_) => {}
            }
        }
        self.dx = None;
        self.retry = Some(Instant::now() + Duration::from_secs(30));
        fallback()
    }
}
