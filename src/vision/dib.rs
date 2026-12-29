//! A single reusable, top-down BGRA DIB for local screen capture.
//! The UI owns it. Workers receive an immutable copy only on change.
use super::{mask_controls, Area, Frame, Result};
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::null_mut,
    sync::Arc,
};
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Default)]
pub(crate) struct Dib(Option<Surface>);
struct Surface {
    w: i32,
    h: i32,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}
impl Surface {
    unsafe fn new(base: HDC, w: i32, h: i32) -> Option<Self> {
        let dc = CreateCompatibleDC(base);
        if dc.is_null() {
            return None;
        }
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(base, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        if old.is_null() || old as isize == -1 {
            DeleteObject(bitmap);
            DeleteDC(dc);
            return None;
        }
        Some(Self {
            w,
            h,
            dc,
            bitmap,
            old,
            bits,
        })
    }
}
impl Dib {
    pub(crate) fn frame(
        &mut self,
        area: Area,
        previous: Option<&Arc<Frame>>,
        bar: Area,
    ) -> Result<Arc<Frame>> {
        unsafe {
            let desktop = GetDC(null_mut());
            if desktop.is_null() {
                return Err("无法获取屏幕".into());
            }
            let frame = self.read(desktop, area, previous, bar);
            ReleaseDC(null_mut(), desktop);
            frame
        }
    }
    unsafe fn read(
        &mut self,
        base: HDC,
        area: Area,
        previous: Option<&Arc<Frame>>,
        bar: Area,
    ) -> Result<Arc<Frame>> {
        let (x, y, w, h) = area;
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 48_000_000 {
            return Err("请框选较小的范围。".into());
        }
        if self.0.as_ref().is_none_or(|s| (s.w, s.h) != (w, h)) {
            self.0 = None;
            self.0 = Surface::new(base, w, h);
        }
        let s = self.0.as_mut().ok_or("无法创建读屏缓冲区。")?;
        let copied = BitBlt(s.dc, 0, 0, w, h, base, x, y, SRCCOPY);
        // GDI owns the memory until the batch is flushed. A failed copy
        // must never expose the previous image as a fresh capture.
        if GdiFlush() == 0 || copied == 0 {
            self.0 = None;
            return Err("无法读取屏幕，请重新打开网页。".into());
        }
        let pixels = std::slice::from_raw_parts_mut(s.bits.cast::<u8>(), (w * h * 4) as usize);
        mask_controls(pixels, area, bar);
        Ok(Frame::from_dib(area, pixels, previous))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_and_resize_do_not_mutate_a_published_frame() {
        unsafe {
            let base = GetDC(null_mut());
            let src = Surface::new(base, 96, 48).unwrap();
            ReleaseDC(null_mut(), base);
            assert_ne!(PatBlt(src.dc, 0, 0, 96, 48, WHITENESS), 0);
            let mut reader = Dib::default();
            let area = (0, 0, 96, 48);
            let bar = Area::default();
            let first = reader.read(src.dc, area, None, bar).unwrap();
            let second = reader.read(src.dc, area, Some(&first), bar).unwrap();
            assert!(Arc::ptr_eq(&first, &second));
            assert_ne!(PatBlt(src.dc, 73, 11, 1, 1, BLACKNESS), 0);
            let changed = reader.read(src.dc, area, Some(&first), bar).unwrap();
            assert!(!changed.same_image(&first));
            assert!(first.solid());
            let small = reader
                .read(src.dc, (0, 0, 60, 30), Some(&changed), bar)
                .unwrap();
            assert_eq!(small.data.len(), 60 * 30 * 4);
            assert!(small.solid());
            assert!(reader.read(src.dc, (0, 0, 0, 7), None, bar).is_err());
        }
    }
}
