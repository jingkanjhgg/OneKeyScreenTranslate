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
use windows_sys::Win32::Foundation::HWND;
mod remote;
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
    surface: crate::vision::Dib,
    dx: Option<Dup>,
    retry: Option<Instant>,
    pub shift: i32,
    pub dirty: Vec<Area>,
    pub gpu_frames: u64,
    pub verified: bool,
    remote: Option<remote::Reader>,
}
impl Capture {
    pub fn compact_frame(
        &mut self,
        area: Area,
        previous: Option<&Arc<Frame>>,
        bar: Area,
    ) -> crate::Result<Arc<Frame>> {
        // Avoid the two extra full-resolution GPU surfaces used by desktop
        // duplication. A compact session never owns both capture paths.
        self.dx = None;
        self.remote = None;
        self.shift = 0;
        self.verified = false;
        self.dirty.clear();
        self.surface.frame(area, previous, bar)
    }
    pub fn remote_frame(
        &mut self,
        area: Area,
        previous: Option<&Arc<Frame>>,
        bar: Area,
        cover: HWND,
        bar_hwnd: HWND,
    ) -> crate::Result<Arc<Frame>> {
        self.shift = 0;
        self.dirty.clear();
        let error = "当前桌面无法分离译文和原文，请关闭「远程显示」或改用「只翻一块」。";
        if self
            .remote
            .as_ref()
            .is_none_or(|r| !r.matches(area, cover, bar_hwnd))
        {
            self.remote = None;
            self.remote = remote::Reader::new(area, cover, bar_hwnd);
        }
        self.remote
            .as_mut()
            .and_then(|r| r.read(area, previous, bar))
            .ok_or_else(|| error.into())
    }
    pub fn frame(
        &mut self,
        area: Area,
        full: bool,
        previous: Option<&Arc<Frame>>,
        visible: &[Line],
        bar: Area,
    ) -> crate::Result<Arc<Frame>> {
        self.shift = 0;
        self.dirty.clear();
        let fallback = || Frame::grab(area, previous, bar);
        if !full || self.retry.is_some_and(|t| Instant::now() < t) {
            return fallback();
        }
        if self.dx.as_ref().is_none_or(|d| d.area != area) {
            self.dx = unsafe { Dup::new(area) };
            self.verified = false
        }
        if let Some(d) = &mut self.dx {
            match unsafe { d.next(previous) } {
                Ok((Some(mut frame), changes, shift)) => {
                    crate::vision::mask_controls(&mut frame.data, area, bar);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{paint, wide};
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Graphics::{Dwm::DwmFlush, Gdi::*},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    };

    // Interactive Windows test. Compare two synthetic windows on this thread.
    // No screen contents, files or user settings are saved.
    #[test]
    #[ignore = "requires an unlocked desktop and briefly shows a test label"]
    fn remote_view_shows_chinese_but_reads_the_underlying_frame() {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let rect = (40, 40, 190, 64);
            let make = |extra| {
                let h = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | extra,
                    wide("STATIC").as_ptr(),
                    wide("").as_ptr(),
                    WS_POPUP,
                    rect.0,
                    rect.1,
                    rect.2,
                    rect.3,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                assert!(!h.is_null());
                h
            };
            let base = make(0);
            let layer = make(WS_EX_LAYERED | WS_EX_TRANSPARENT);
            SetLayeredWindowAttributes(layer, paint::CLEAR, 255, LWA_COLORKEY);
            // Both GDI and the filtered reader sample the compositor. Give
            // both paths a completed refresh after each synthetic draw.
            // No retries of the assertions or of the first captured frame.
            let present = || {
                assert_ne!(GdiFlush(), 0);
                assert_eq!(DwmFlush(), 0);
                assert_eq!(DwmFlush(), 0);
            };
            let show = |hw, image: &paint::Canvas| {
                SetWindowPos(
                    hw,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOMOVE,
                );
                UpdateWindow(hw);
                let dc = GetDC(hw);
                assert_ne!(BitBlt(dc, 0, 0, rect.2, rect.3, image.dc, 0, 0, SRCCOPY), 0);
                ReleaseDC(hw, dc);
                present();
            };
            let dc = GetDC(base);
            let original = paint::Canvas::new(dc, rect.2, rect.3, 1.);
            let overlay = paint::Canvas::new(dc, rect.2, rect.3, 1.);
            ReleaseDC(base, dc);
            let lines = [Line {
                rect: (16, 12, 142, 36),
                height: 24,
                color: 0xffffff,
                text: "Settings".into(),
                cell: None,
                translated: "设置".into(),
            }];
            original.fill((0, 0, rect.2, rect.3), 0xffffff);
            original.text(lines[0].rect, "Settings", 22, 0, false, false);
            overlay.overlay(&lines);
            let bar = Area::default();
            show(base, &original);
            let before = Frame::grab(rect, None, bar).unwrap();
            // The application starts sampling before the first label is shown.
            let mut capture = Capture::default();
            let initial = capture
                .remote_frame(rect, Some(&before), bar, layer, null_mut())
                .unwrap();
            assert!(Arc::ptr_eq(&before, &initial));
            show(layer, &overlay);
            let seen = Frame::grab(rect, None, bar).unwrap();
            // Sample the same rectangle as a screen recorder, including the
            // interval *inside* the OCR read, not just its final state.
            let running = std::sync::atomic::AtomicBool::new(true);
            use std::sync::atomic::Ordering::Relaxed;
            let clean = std::thread::scope(|scope| {
                let observer = scope.spawn(|| {
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                    let (mut total, mut flashes) = (0, 0);
                    let start = Instant::now();
                    while running.load(Relaxed) && start.elapsed() < Duration::from_secs(5) {
                        let screen = Frame::grab(rect, None, bar).unwrap();
                        total += 1;
                        if !seen.same(&screen, lines[0].rect) {
                            flashes += 1;
                        }
                        std::thread::sleep(Duration::from_millis(4));
                    }
                    (total, flashes)
                });
                let mut current = before.clone();
                let result = (|| -> crate::Result<_> {
                    for _ in 0..16 {
                        current =
                            capture.remote_frame(rect, Some(&current), bar, layer, null_mut())?;
                        DwmFlush();
                    }
                    Ok(current)
                })();
                running.store(false, Relaxed);
                let (samples, flashes) = observer.join().unwrap();
                println!("recorder samples={samples}, flashes={flashes}");
                assert!(samples > 0);
                assert_eq!(flashes, 0, "the recorder saw the source during OCR");
                result.unwrap()
            });
            let after = Frame::grab(rect, None, bar).unwrap();
            // Change only pixels beneath an opaque label without raising the base.
            let dc = GetDC(base);
            let patch = (48, 22, 25, 14);
            let brush = CreateSolidBrush(0x102040);
            assert_ne!(FillRect(dc, &paint::rect(patch), brush), 0);
            DeleteObject(brush);
            ReleaseDC(base, dc);
            present();
            let changed = capture
                .remote_frame(rect, Some(&clean), bar, layer, null_mut())
                .unwrap();
            let external = Frame::grab(rect, None, bar).unwrap();
            let pos = ((patch.1 * rect.2 + patch.0) * 4) as usize;
            assert_eq!(&changed.data[pos..pos + 3], &[0x10, 0x20, 0x40]);
            assert!(external.data == seen.data, "the label must remain visible");
            ShowWindow(layer, SW_HIDE);
            DwmFlush();
            show(layer, &overlay);
            let shown = capture
                .remote_frame(rect, Some(&changed), bar, layer, null_mut())
                .unwrap();
            assert!(
                Arc::ptr_eq(&changed, &shown),
                "showing the overlay must not feed it back into OCR"
            );
            // Recreate the reader after a resize and after stop/start. Keep
            // the same screen-space patch when the capture origin changes.
            for size in [181, 181, 190] {
                let smaller = (rect.0 + 1, rect.1, size - 1, rect.3 - 1);
                let moved = capture
                    .remote_frame(smaller, None, bar, layer, null_mut())
                    .unwrap();
                let i = ((patch.1 * smaller.2 + patch.0 - 1) * 4) as usize;
                assert_eq!(&moved.data[i..i + 3], &[0x10, 0x20, 0x40]);
            }
            drop(capture);
            let restarted = Capture::default()
                .remote_frame(rect, Some(&changed), bar, layer, null_mut())
                .unwrap();
            assert!(Arc::ptr_eq(&changed, &restarted));
            let mut affinity = 1;
            let ok = GetWindowDisplayAffinity(layer, &mut affinity);
            DestroyWindow(layer);
            DestroyWindow(base);
            assert!(!seen.same(&before, lines[0].rect));
            assert!(Arc::ptr_eq(&before, &clean), "OCR must see Settings");
            assert!(seen.data == after.data, "keep the translated image");
            assert_ne!(ok, 0);
            assert_eq!(affinity, WDA_NONE);
        }
    }
}
