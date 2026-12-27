//! Filter only the translator's own view of the desktop. Changing display
//! affinity even for a single BitBlt also removes labels from remote viewers.
use crate::vision::{mask_controls, Area, Frame};
use std::{cell::Cell, ffi::c_void, ptr::null_mut, sync::Arc};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::HRGN,
    UI::{Magnification::*, WindowsAndMessaging::*},
};

// MagSetWindowSource calls back synchronously on the window thread. Transfer
// ownership for one read only. Late or unrelated callbacks cannot access a
// caller's stack or reuse the previous image.
thread_local! {
    static PENDING: Cell<Option<Frame>> = const { Cell::new(None) };
}

unsafe extern "system" fn receive(
    // Windows can pass an internal window handle here.
    _: HWND,
    source: *mut c_void,
    header: MAGIMAGEHEADER,
    _: *mut c_void,
    _: MAGIMAGEHEADER,
    _: RECT,
    _: RECT,
    _: HRGN,
) -> i32 {
    let Some(mut frame) = PENDING.take() else {
        return 0;
    };
    frame.data.clear();
    let (_, _, w, h) = frame.area;
    let row = w as usize * 4;
    let stride = header.stride as usize;
    let start = header.offset as usize;
    let Some(length) = (h as usize - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(row))
    else {
        return 0;
    };
    let valid = !source.is_null()
        && header.width == w as u32
        && header.height == h as u32
        && stride >= row
        && length <= isize::MAX as usize
        && length <= header.cbSize.saturating_sub(start);
    if valid {
        // The source is valid only inside the callback. Discard row padding.
        let pixels = std::slice::from_raw_parts(source.cast::<u8>().add(start), length);
        if row == stride {
            frame.data.extend_from_slice(pixels);
        } else {
            for line in pixels.chunks(stride) {
                frame.data.extend_from_slice(&line[..row]);
            }
        }
    }
    PENDING.set(Some(frame));
    valid as i32
}

pub(super) struct Reader {
    host: HWND,
    window: HWND,
    cover: HWND,
    bar: HWND,
    size: (i32, i32),
    buffer: Vec<u8>,
}

impl Reader {
    pub fn matches(&self, area: Area, cover: HWND, bar: HWND) -> bool {
        self.size == (area.2, area.3) && self.cover == cover && self.bar == bar
    }

    pub fn new((_, _, w, h): Area, cover: HWND, bar: HWND) -> Option<Self> {
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 48_000_000 || cover.is_null() {
            return None;
        }
        unsafe {
            if MagInitialize() == 0 {
                return None;
            }
            // The host stays hidden for the entire session. The child must
            // match the capture size to avoid scaling or cropping the source.
            let mut reader = Self {
                host: CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    windows_sys::core::w!("STATIC"),
                    null_mut(),
                    WS_POPUP,
                    0,
                    0,
                    w,
                    h,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                window: null_mut(),
                cover,
                bar,
                size: (w, h),
                buffer: Vec::new(),
            };
            if reader.host.is_null() {
                return None;
            }
            reader.window = CreateWindowExW(
                0,
                WC_MAGNIFIER,
                null_mut(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                w,
                h,
                reader.host,
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if reader.window.is_null()
                || MagSetImageScalingCallback(reader.window, Some(receive)) == 0
            {
                return None;
            }
            Some(reader)
        }
    }

    pub fn read(
        &mut self,
        area: Area,
        previous: Option<&Arc<Frame>>,
        bar: Area,
    ) -> Option<Arc<Frame>> {
        // Filtering a hidden window can succeed but miss its next visible
        // surface. Refresh the private filter after every show or recreation,
        // including a hide/show cycle between polls.
        let mut excludes = [self.cover, self.bar];
        let count = if !self.bar.is_null() && self.bar != self.cover {
            2
        } else {
            1
        };
        // Prefer excluding both overlay and control bar so underlying pixels
        // stay intact (no artificial white cutout). Fall back to masking bar
        // only if the OS refuses the multi-window filter list.
        let filtered_bar = count == 2
            && unsafe {
                MagSetWindowFilterList(self.window, MW_FILTERMODE_EXCLUDE, 2, excludes.as_mut_ptr())
            } != 0;
        if !filtered_bar
            && unsafe {
                MagSetWindowFilterList(self.window, MW_FILTERMODE_EXCLUDE, 1, excludes.as_mut_ptr())
            } == 0
        {
            return None;
        }
        self.buffer.clear();
        let frame = Frame {
            area,
            data: std::mem::take(&mut self.buffer),
        };
        PENDING.set(Some(frame));
        let ok = unsafe { MagSetWindowSource(self.window, crate::paint::rect(area)) };
        let mut frame = PENDING.take()?;
        if ok == 0 || frame.data.is_empty() {
            return None;
        }
        if !filtered_bar {
            mask_controls(&mut frame.data, area, bar);
        }
        if let Some(old) = previous.filter(|old| old.area == area && old.data == frame.data) {
            self.buffer = frame.data;
            return Some(old.clone());
        }
        Some(Arc::new(frame))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe {
            if !self.host.is_null() {
                DestroyWindow(self.host);
            }
            MagUninitialize();
        }
    }
}
