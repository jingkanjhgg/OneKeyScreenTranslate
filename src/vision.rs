use crate::{translate, wide, Result};
use std::{
    ffi::{c_void, CStr, CString},
    mem::zeroed,
    path::Path,
    ptr::null_mut,
    sync::Arc,
};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, System::LibraryLoader::*};
pub type Area = (i32, i32, i32, i32);
#[derive(Clone)]
pub struct Frame {
    pub area: Area,
    pub data: Vec<u8>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub rect: Area,
    pub text: String,
    pub translated: String,
    pub color: u32,
    pub height: i32,
}
// Clip in frame coordinates. A control may straddle two windows or monitors.
fn patch_pixels(pixels: &mut [u8], frame: Area, patch: Area, source: Option<&[u8]>) {
    let (_, _, w, h) = frame;
    let (x, y, pw, ph) = patch;
    let left = x.max(0);
    let right = (x + pw).min(w);
    if right <= left {
        return;
    }
    for row in y.max(0)..(y + ph).min(h) {
        let range = (row * w + left) as usize * 4..(row * w + right) as usize * 4;
        if let Some(old) = source {
            pixels[range.clone()].copy_from_slice(&old[range]);
        } else {
            pixels[range].fill(255);
        }
    }
}
pub fn mask_controls(pixels: &mut [u8], area: Area, bar: Area) {
    let (x, y, w, h) = bar;
    patch_pixels(pixels, area, (x - area.0, y - area.1, w, h), None);
}
impl Frame {
    // The DIB is valid only until DeleteObject. Compare it in place before
    // allocating another full 4K frame, including pixels outside OCR regions.
    fn from_dib(area: Area, bytes: &[u8], previous: Option<&Arc<Self>>) -> Arc<Self> {
        if let Some(prev) = previous.filter(|prev| prev.area == area && prev.data == bytes) {
            return Arc::clone(prev);
        }
        Arc::new(Self {
            area,
            data: bytes.to_vec(),
        })
    }
    pub fn grab(area: Area, previous: Option<&Arc<Self>>, bar: Area) -> Result<Arc<Self>> {
        Self::read_desktop(area, |pixels| {
            mask_controls(pixels, area, bar);
            Self::from_dib(area, pixels, previous)
        })
    }
    // Never send a composite frame to OCR. Use it only to decide whether
    // another clean read is necessary while the remote viewer sees the labels.
    pub fn unchanged_around(&self, labels: &[Line], bar: Area) -> Result<bool> {
        Self::read_desktop(self.area, |pixels| {
            for line in labels {
                let (rect, _) = crate::paint::label_layout(line);
                patch_pixels(pixels, self.area, rect, Some(&self.data));
            }
            mask_controls(pixels, self.area, bar);
            pixels == self.data.as_slice()
        })
    }
    fn read_desktop<T>(area: Area, read: impl FnOnce(&mut [u8]) -> T) -> Result<T> {
        unsafe {
            let (x, y, w, h) = area;
            if w <= 0 || h <= 0 || w as i64 * h as i64 > 48_000_000 {
                return Err("请框选较小的范围。".into());
            }
            let desktop = GetDC(null_mut());
            if desktop.is_null() {
                return Err("无法获取屏幕".into());
            }
            let dc = CreateCompatibleDC(desktop);
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bytes = null_mut();
            let bmp = CreateDIBSection(desktop, &bi, DIB_RGB_COLORS, &mut bytes, null_mut(), 0);
            let prev = SelectObject(dc, bmp);
            let good = !bytes.is_null() && BitBlt(dc, 0, 0, w, h, desktop, x, y, SRCCOPY) != 0;
            GdiFlush();
            let frame = good.then(|| {
                read(std::slice::from_raw_parts_mut(
                    bytes.cast::<u8>(),
                    (w * h * 4) as usize,
                ))
            });
            SelectObject(dc, prev);
            DeleteObject(bmp);
            DeleteDC(dc);
            ReleaseDC(null_mut(), desktop);
            frame.ok_or_else(|| "无法读取屏幕，请重新打开网页。".into())
        }
    }
    pub fn png(path: &Path) -> Result<Self> {
        let mut decoder = png::Decoder::new(std::fs::File::open(path).map_err(|_| "没有测试样图")?);
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().map_err(|_| "图像无效")?;
        let mut bytes = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut bytes).map_err(|_| "图像无效")?;
        let channels = info.color_type.samples();
        let data = bytes[..info.buffer_size()]
            .chunks_exact(channels)
            .flat_map(|p| {
                if channels >= 3 {
                    [p[2], p[1], p[0], 255]
                } else {
                    [p[0], p[0], p[0], 255]
                }
            })
            .collect();
        Ok(Self {
            area: (0, 0, info.width as i32, info.height as i32),
            data,
        })
    }
    pub fn same(&self, b: &Frame, r: Area) -> bool {
        self.same_at(b, r, 0)
    }
    fn same_at(&self, b: &Frame, r: Area, dy: i32) -> bool {
        if self.area != b.area {
            return false;
        }
        let (x, y, w, h) = r;
        let (_, _, fw, fh) = self.area;
        if x < 0
            || y < 0
            || x + w > fw
            || y + h > fh
            || w < 1
            || h < 1
            || y + dy < 0
            || y + h + dy > fh
        {
            return false;
        }
        (y..y + h).all(|t| {
            let i = ((t * fw + x) * 4) as usize;
            let j = i + (w * 4) as usize;
            let dest = ((t + dy) * fw + x) as usize * 4;
            self.data[i..j] == b.data[dest..dest + (j - i)]
        })
    }
    pub fn track(&self, next: &Frame, boxes: &mut Vec<Line>) {
        self.track_hint(next, boxes, 0)
    }
    pub fn track_hint(&self, next: &Frame, boxes: &mut Vec<Line>, hint: i32) {
        if self.area != next.area {
            boxes.clear();
            return;
        }
        let mut shift = None;
        boxes.retain_mut(|b| {
            if self.same(next, b.rect) {
                return true;
            }
            if hint != 0 && self.same_at(next, b.rect, hint) {
                b.rect.1 += hint;
                return true;
            }
            let dy = *shift.get_or_insert_with(|| scroll_offset(next, self));
            if dy == 0 || !self.same_at(next, b.rect, dy) {
                return false;
            }
            b.rect.1 += dy;
            true
        });
        // A fixed toolbar and a scrolled paragraph must never share the same pixels.
        let mut keep = Vec::with_capacity(boxes.len());
        for b in boxes.drain(..) {
            if !keep
                .iter()
                .any(|p: &Line| overlap(p.rect, b.rect) * 2 > area_of(p.rect).min(area_of(b.rect)))
            {
                keep.push(b);
            }
        }
        *boxes = keep;
    }
    pub fn color(&self, r: Area) -> u32 {
        let (x, y, w, h) = r;
        let (_, _, fw, fh) = self.area;
        let mut samples = vec![];
        for cx in (x..x + w).step_by((w / 32).max(1) as usize) {
            for cy in [y - 1, y + h, y, y + h - 1] {
                let i = 4 * (cy.clamp(0, fh - 1) * fw + cx.clamp(0, fw - 1)) as usize;
                let b = self.data[i] as u32;
                let g = self.data[i + 1] as u32;
                let red = self.data[i + 2] as u32;
                samples.push((g * 6 + red * 3 + b, red | (g << 8) | (b << 16)));
            }
        }
        samples.sort_unstable();
        samples
            .get(samples.len() / 2)
            .map(|t| t.1)
            .unwrap_or(0xffffff)
    }
    pub fn signature(&self) -> Vec<u32> {
        self.update_signature(&[], &[])
    }
    pub fn update_signature(&self, old: &[u32], dirty: &[Area]) -> Vec<u32> {
        let (_, _, w, h) = self.area;
        let mut v = Vec::new();
        for by in (0..h).step_by(64) {
            for bx in (0..w).step_by(96) {
                if !dirty.is_empty()
                    && dirty.len() < 72
                    && !dirty.iter().any(|r| overlap(*r, (bx, by, 96, 64)) > 0)
                {
                    if let Some(&k) = old.get(v.len()) {
                        v.push(k);
                        continue;
                    }
                }
                let mut f = 2166136261u32;
                for y in (by..(by + 64).min(h)).step_by(3) {
                    for x in (bx..(bx + 96).min(w)).step_by(3) {
                        let i = ((y * w + x) * 4) as usize;
                        let c = &self.data[i..i + 3];
                        f = (f ^ u32::from_le_bytes([c[0], c[1], c[2], 0])).wrapping_mul(16777619);
                    }
                }
                v.push(f);
            }
        }
        v
    }
}
type Ptr = *mut c_void;
macro_rules! ffi { ($($name:ident($($arg:ty),*) -> $ret:ty;)+)=>{
 #[allow(non_snake_case)]
 struct Native{module:HMODULE,$($name:unsafe extern "C" fn($($arg),*)->$ret,)+}
 impl Native{
 unsafe fn load(dir:&Path)->Result<Self>{
 let path=wide(&dir.join("tesseract50.dll").to_string_lossy());
 let m=LoadLibraryExW(path.as_ptr(),null_mut(),LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32);
 if m.is_null(){return Err(format!("无法装入识字组件（{}）。请保留完整程序目录。",GetLastError()))}
 Ok(Self{module:m,$($name:std::mem::transmute(GetProcAddress(m,concat!(stringify!($name),"\0").as_ptr()).ok_or("识字组件不匹配")?),)+})
 }
 }
 impl Drop for Native{fn drop(&mut self){unsafe{FreeLibrary(self.module);}}}
}}
ffi! {
 TessBaseAPICreate()->Ptr;
 TessBaseAPIInit3(Ptr,*const i8,*const i8)->i32;
 TessBaseAPISetPageSegMode(Ptr,i32)->();
 TessBaseAPISetImage(Ptr,*const u8,i32,i32,i32,i32)->();
 TessBaseAPISetSourceResolution(Ptr,i32)->();
 TessBaseAPIRecognize(Ptr,Ptr)->i32;
 TessBaseAPIGetIterator(Ptr)->Ptr;
 TessBaseAPIGetUTF8Text(Ptr)->*mut i8;
 TessBaseAPIMeanTextConf(Ptr)->i32;
 TessResultIteratorGetPageIterator(Ptr)->Ptr;
 TessResultIteratorCopy(Ptr)->Ptr;
 TessPageIteratorIsAtFinalElement(Ptr,i32,i32)->i32;
 TessPageIteratorBoundingBox(Ptr,i32,*mut i32,*mut i32,*mut i32,*mut i32)->i32;
 TessResultIteratorGetUTF8Text(Ptr,i32)->*mut i8;
 TessResultIteratorConfidence(Ptr,i32)->f32;
 TessResultIteratorNext(Ptr,i32)->i32;
 TessDeleteText(*mut i8)->();
 TessResultIteratorDelete(Ptr)->();
 TessBaseAPIClear(Ptr)->();
 TessBaseAPIDelete(Ptr)->();
}
pub struct Reader {
    backup: Option<crate::paddle::Paddle>,
    backup_path: Option<std::path::PathBuf>,
    lib: Native,
    api: Ptr,
    lang: usize,
    previous: Option<(std::sync::Arc<Frame>, Vec<Line>)>,
}
// Find a vertical scroll from unambiguous row hashes. A hash proposes a displacement;
// only byte-identical rows are ever reused.
fn scroll_offset(frame: &Frame, old: &Frame) -> i32 {
    use std::collections::HashMap;
    if frame.area != old.area {
        return 0;
    }
    let (_, _, w, _) = frame.area;
    let stride = w as usize * 4;
    // Scrollbars and fixed sidebars can change independently of the article.
    let inset = if w >= 800 { stride / 5 / 4 * 4 } else { 0 };
    let rows = |f: &Frame| {
        f.data
            .chunks_exact(stride)
            .map(|row| {
                let mut a = 2166136261u32;
                for pixel in row[inset..stride - inset].chunks_exact(4).step_by(8) {
                    a = (a ^ u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 0]))
                        .wrapping_mul(16777619);
                }
                a
            })
            .collect::<Vec<_>>()
    };
    let mut positions = HashMap::new();
    for (i, key) in rows(old).into_iter().enumerate() {
        positions
            .entry(key)
            .and_modify(|n| *n = -1i32)
            .or_insert(i as i32);
    }
    let mut votes = HashMap::new();
    for (y, key) in rows(frame).iter().enumerate() {
        if let Some(&i) = positions.get(key) {
            if i >= 0 {
                *votes.entry(y as i32 - i).or_insert(0u32) += 1;
            }
        }
    }
    // Stationary boxes have already passed same(). A sticky toolbar often
    // outvotes a moving text column. Each nonzero hint still needs pixel proof.
    votes.remove(&0);
    votes
        .into_iter()
        .max_by_key(|&(d, v)| (v, std::cmp::Reverse(d.abs())))
        .filter(|&(_, v)| v >= 12)
        .map_or(0, |(d, _)| d)
}
fn area_of(r: Area) -> i32 {
    r.2 * r.3
}
fn overlap(a: Area, b: Area) -> i32 {
    ((a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0)).max(0)
        * ((a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1)).max(0)
}
fn restore_stable(old: &Frame, frame: &Frame, previous: &[Line], fresh: &mut Vec<Line>) {
    // Cropping can make OCR merge neighbouring buttons. Reuse only intact
    // rectangles, including a small border to catch edits just outside a word.
    let mut stable = previous.to_vec();
    let (_, _, w, h) = old.area;
    for b in &mut stable {
        let (x, y, dx, dy) = b.rect;
        let l = (x - 5).max(0);
        let t = (y - 2).max(0);
        b.rect = (l, t, (x + dx + 5).min(w) - l, (y + dy + 2).min(h) - t);
    }
    old.track(frame, &mut stable);
    let mut restored = Vec::new();
    for mut b in stable {
        if b.rect.0 <= 0 || b.rect.1 <= 0 || b.rect.0 + b.rect.2 >= w || b.rect.1 + b.rect.3 >= h {
            continue;
        }
        b.rect = (b.rect.0 + 5, b.rect.1 + 2, b.rect.2 - 10, b.rect.3 - 4);
        restored.push(b)
    }
    // Preserve a genuinely expanded line if only its old prefix still matches.
    fresh.retain(|b| {
        let mut n = 0;
        let mut covered = 0;
        for p in &restored {
            let cross = overlap(p.rect, b.rect);
            if cross * 5 > area_of(p.rect) * 3 {
                n += 1
            }
            covered += cross;
        }
        n < 2 && covered * 5 < area_of(b.rect) * 4
    });
    for b in restored {
        if !fresh
            .iter()
            .any(|p| overlap(b.rect, p.rect) * 3 > area_of(p.rect).min(area_of(b.rect)))
        {
            fresh.push(b);
        }
    }
}
fn carry(frame: &Frame, old: &Frame, lines: &[Line]) -> Option<(Vec<Line>, Vec<(i32, i32)>)> {
    if frame.area != old.area {
        return None;
    }
    let (_, _, w, h) = frame.area;
    let stride = w as usize * 4;
    let offset = scroll_offset(frame, old);
    let exclude = if w >= 800 && offset != 0 { 32 * 4 } else { 0 };
    let mut same = vec![false; h as usize];
    let mut keep = Vec::new();
    for y in 0..h {
        let from = y - offset;
        if from < 0 || from >= h {
            continue;
        }
        let a = y as usize * stride;
        let b = from as usize * stride;
        same[y as usize] = frame.data[a..a + stride - exclude] == old.data[b..b + stride - exclude];
    }
    if offset == 0 && same.iter().all(|x| *x) {
        return Some((lines.to_vec(), vec![]));
    }
    let mut bands: Vec<(i32, i32)> = vec![];
    for (y, ok) in same.into_iter().enumerate() {
        if !ok {
            let a = (y as i32 - 32).max(0);
            let b = (y as i32 + 33).min(h);
            if let Some(last) = bands.last_mut().filter(|p| p.1 >= a) {
                last.1 = b
            } else {
                bands.push((a, b))
            }
        }
    }
    for (start, end) in &mut bands {
        loop {
            let initial = (*start, *end);
            for l in lines {
                let top = l.rect.1 + offset - 5;
                let bottom = l.rect.1 + offset + l.rect.3 + 5;
                if top < *end && bottom > *start {
                    *start = (*start).min(top.max(0));
                    *end = (*end).max(bottom.min(h));
                }
            }
            if initial == (*start, *end) {
                break;
            }
        }
    }
    if bands.len() > 3
        || bands.windows(2).any(|pair| pair[0].1 >= pair[1].0)
        || bands.iter().map(|(a, b)| b - a).sum::<i32>() * 2 >= h
    {
        return None;
    }
    for l in lines {
        let top = l.rect.1 + offset;
        let bottom = top + l.rect.3;
        if top >= 0 && bottom <= h && !bands.iter().any(|(a, b)| top < *b && bottom > *a) {
            let mut m = l.clone();
            if !old.same_at(frame, l.rect, offset) {
                return None;
            }
            m.rect.1 = top;
            keep.push(m);
        }
    }
    Some((keep, bands))
}
// Three repeating Catmull-Rom phases for a 3:2 pixel-center resize.
fn enlarge(input: &[u8], width: usize, height: usize) -> Vec<u8> {
    fn blend(i: usize, n: usize) -> ([usize; 4], [i32; 4]) {
        let phase = i % 3;
        let base = (i / 3 * 2) as isize + phase as isize - 1;
        let ix = [-1, 0, 1, 2].map(|d| (base + d).clamp(0, n as isize - 1) as usize);
        let weights = [[-5, 57, 405, -25], [-27, 243, 243, -27], [-25, 405, 57, -5]][phase];
        (ix, weights)
    }
    let w = width * 3 / 2;
    let h = height * 3 / 2;
    let xs: Vec<_> = (0..w).map(|x| blend(x, width)).collect();
    let mut tmp = vec![0; w * height];
    let mut out = vec![0; w * h];
    for (src, dst) in input.chunks_exact(width).zip(tmp.chunks_exact_mut(w)) {
        for (&(a, b), v) in xs.iter().zip(dst.iter_mut()) {
            *v = ((src[a[0]] as i32 * b[0]
                + src[a[1]] as i32 * b[1]
                + src[a[2]] as i32 * b[2]
                + src[a[3]] as i32 * b[3]
                + 216)
                / 432)
                .clamp(0, 255) as u8;
        }
    }
    for (y, dst) in out.chunks_exact_mut(w).enumerate() {
        let (a, b) = blend(y, height);
        let rows = a.map(|i| &tmp[i * w..(i + 1) * w]);
        for (x, v) in dst.iter_mut().enumerate() {
            *v = ((rows[0][x] as i32 * b[0]
                + rows[1][x] as i32 * b[1]
                + rows[2][x] as i32 * b[2]
                + rows[3][x] as i32 * b[3]
                + 216)
                / 432)
                .clamp(0, 255) as u8;
        }
    }
    out
}
impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { (self.lib.TessBaseAPIDelete)(self.api) }
    }
}
impl Reader {
    pub fn new(root: &Path, lang: usize) -> Result<Self> {
        unsafe {
            let lib = Native::load(root)?;
            let api = (lib.TessBaseAPICreate)();
            if api.is_null() {
                return Err("无法创建识字服务。".into());
            }
            let reader = Self {
                backup: None,
                backup_path: Some(root.join("paddle")),
                lib,
                api,
                lang,
                previous: None,
            };
            let model = CString::new(
                [
                    "Latin+jpn+kor+chi_sim",
                    "eng",
                    "jpn",
                    "kor",
                    "deu",
                    "fra",
                    "spa",
                ][lang],
            )
            .unwrap();
            // The application sets its working directory once at startup. This also handles non-ASCII install paths.
            let dir = CString::new("tessdata").unwrap();
            if (reader.lib.TessBaseAPIInit3)(api, dir.as_ptr(), model.as_ptr()) != 0 {
                return Err("找不到识字语言包，请保留 tessdata 文件夹。".into());
            }
            (reader.lib.TessBaseAPISetPageSegMode)(api, 11);
            Ok(reader)
        }
    }
    pub fn language(&self) -> usize {
        self.lang
    }
    pub fn read_screen(&mut self, f: std::sync::Arc<Frame>) -> Result<Vec<Line>> {
        let (x, y, w, h) = f.area;
        let reuse = self
            .previous
            .as_ref()
            .and_then(|(old, lines)| carry(&f, old, lines));
        let mut lines = if let Some((mut kept, bands)) = reuse {
            let mut complete = true;
            for (start, end) in bands {
                let crop = Frame {
                    area: (x, y + start, w, end - start),
                    data: f.data[(w * 4 * start) as usize..(w * 4 * end) as usize].to_vec(),
                };
                let mut added = self.read_raw(&crop)?;
                if added.iter().any(|l| {
                    (start > 0 && l.rect.1 <= 2)
                        || (end < h && l.rect.1 + l.rect.3 >= end - start - 2)
                }) {
                    complete = false;
                    break;
                }
                for l in &mut added {
                    l.rect.1 += start;
                }
                kept.extend(added);
            }
            if complete {
                kept
            } else {
                self.read_raw(&f)?
            }
        } else {
            self.read_raw(&f)?
        };
        if let Some((old, prior)) = &self.previous {
            if old.area == f.area {
                restore_stable(old, &f, prior, &mut lines);
            }
        }
        self.previous = Some((f, lines.clone()));
        Ok(paragraphs(lines))
    }
    pub fn forget_frame(&mut self) {
        self.previous = None;
    }
    pub fn read(&mut self, frame: &Frame) -> Result<Vec<Line>> {
        self.read_raw(frame).map(paragraphs)
    }
    pub fn read_raw(&mut self, frame: &Frame) -> Result<Vec<Line>> {
        let (_, _, w, h) = frame.area;
        let large = w >= 3200 && h >= 120;
        let scale = if w.max(h) <= 2560 && w * h <= 4_400_000 {
            3
        } else {
            2
        };
        let sw = if large { w * 2 / 3 } else { w * scale / 2 };
        let sh = if large { h * 2 / 3 } else { h * scale / 2 };
        let avg: usize = frame
            .data
            .chunks_exact(4)
            .step_by(67)
            .map(|p| p[1] as usize)
            .sum();
        let dark = avg < 110 * ((w * h) as usize).div_ceil(67);
        let colorful = frame
            .data
            .chunks_exact(4)
            .step_by(67)
            .filter(|p| p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) >= 60)
            .count()
            * 4
            >= ((w * h) as usize).div_ceil(67);
        let mut gray: Vec<u8> = frame
            .data
            .chunks_exact(4)
            .map(|p| {
                let v =
                    ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77 + 128) >> 8) as u8;
                if dark {
                    255 - v
                } else {
                    v
                }
            })
            .collect();
        // Normalize the local background before binarizing mixed dark and colored panels.
        if colorful && !large {
            let stride = w as usize;
            for by in (0..h as usize).step_by(32) {
                let bottom = (by + 32).min(h as usize);
                for bx in (0..w as usize).step_by(40) {
                    let right = (bx + 40).min(stride);
                    let mut s: Vec<_> = (by..bottom)
                        .step_by(3)
                        .flat_map(|y| {
                            gray[y * stride + bx..y * stride + right]
                                .iter()
                                .step_by(3)
                                .copied()
                        })
                        .collect();
                    s.sort_unstable();
                    let base = s[s.len() / 2] as i32;
                    for y in by..bottom {
                        for v in &mut gray[y * stride + bx..y * stride + right] {
                            let diff = if base > 125 {
                                base - *v as i32
                            } else {
                                *v as i32 - base
                            };
                            *v = (255
                                - ((diff - 6).max(0) * 255
                                    / ((base.max(255 - base) * 3 / 4).clamp(78, 150))))
                            .clamp(0, 255) as u8;
                        }
                    }
                }
            }
        }
        if large {
            // Downsample 150% desktop pixels. Use weighted samples instead of discarding
            // thin strokes. Keep the inverse transform tied to the actual raster size.
            let mut small = vec![0u8; (sw * sh) as usize];
            for oy in 0..sh {
                let y = (oy * 3 / 2) as usize;
                let wy = if oy % 2 == 0 { 2 } else { 1 };
                let a = &gray[y * w as usize..];
                let b = &a[w as usize..];
                for ox in 0..sw {
                    let x = (ox * 3 / 2) as usize;
                    let wx = if ox % 2 == 0 { 2 } else { 1 };
                    let top = wx * a[x] as i32 + (3 - wx) * a[x + 1] as i32;
                    let bottom = wx * b[x] as i32 + (3 - wx) * b[x + 1] as i32;
                    small[(oy * sw + ox) as usize] = ((top * wy + bottom * (3 - wy) + 4) / 9) as u8;
                }
            }
            gray = small;
        } else if scale == 3 {
            gray = enlarge(&gray, w as usize, h as usize)
        }
        let mut out = vec![];
        let mut weak = Vec::new();
        unsafe {
            let l = &self.lib;
            (l.TessBaseAPISetImage)(self.api, gray.as_ptr(), sw, sh, 1, sw);
            (l.TessBaseAPISetSourceResolution)(self.api, if large { 96 } else { 48 * scale });
            if (l.TessBaseAPIRecognize)(self.api, null_mut()) != 0 {
                (l.TessBaseAPIClear)(self.api);
                return Err("没能识别这个画面，请重试。".into());
            }
            let it = (l.TessBaseAPIGetIterator)(self.api);
            if !it.is_null() {
                loop {
                    let mut a = 0;
                    let mut b = 0;
                    let mut c = 0;
                    let mut d = 0;
                    if (l.TessPageIteratorBoundingBox)(
                        (l.TessResultIteratorGetPageIterator)(it),
                        2,
                        &mut a,
                        &mut b,
                        &mut c,
                        &mut d,
                    ) != 0
                        && (l.TessResultIteratorConfidence)(it, 2) >= 30.0
                    {
                        let raw = (l.TessResultIteratorGetUTF8Text)(it, 2);
                        if !raw.is_null() {
                            let mut text = CStr::from_ptr(raw)
                                .to_string_lossy()
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            (l.TessDeleteText)(raw);
                            if text.starts_with("| ") && text.split_whitespace().count() >= 4 {
                                text.replace_range(..1, "I");
                            }
                            let add = |out: &mut Vec<Line>, text: String, (a, b, c, d): Area| {
                                let num = if large { 3 } else { 2 };
                                let x = (a * num / scale).max(0);
                                let y = (b * num / scale).max(0);
                                let width = ((c * num + scale - 1) / scale).min(w) - x;
                                let height = ((d * num + scale - 1) / scale).min(h) - y;
                                if width > 4 && height >= 5 {
                                    let rect = (x, y, width, height);
                                    out.push(Line {
                                        rect,
                                        text,
                                        translated: String::new(),
                                        color: frame.color(rect),
                                        height,
                                    });
                                }
                            };
                            if translate::foreign(&text, self.lang) && text.chars().count() <= 520 {
                                let k = out.len();
                                add(&mut out, text, (a, b, c, d));
                                if let Some(line) = out.get(k) {
                                    let conf = (l.TessResultIteratorConfidence)(it, 2);
                                    if self.lang <= 1
                                        && (conf < 74.
                                            || (line.height <= 17 || colorful) && conf < 85.)
                                        && line.text.is_ascii()
                                        && !translate::verbatim(&line.text)
                                    {
                                        weak.push((k, conf));
                                    }
                                }
                            } else if self.lang == 0
                                && translate::chinese(&text)
                                && text.chars().filter(char::is_ascii_alphabetic).count() >= 3
                            {
                                // Limit the cover to foreign word boxes, leaving adjacent Chinese labels untouched.
                                let words = (l.TessResultIteratorCopy)(it);
                                if !words.is_null() {
                                    let mut run = String::new();
                                    let mut rect = (0, 0, 0, 0);
                                    loop {
                                        let page = (l.TessResultIteratorGetPageIterator)(words);
                                        let last =
                                            (l.TessPageIteratorIsAtFinalElement)(page, 2, 3) != 0;
                                        let raw = (l.TessResultIteratorGetUTF8Text)(words, 3);
                                        let token = if raw.is_null() {
                                            String::new()
                                        } else {
                                            let s = CStr::from_ptr(raw)
                                                .to_string_lossy()
                                                .trim()
                                                .to_owned();
                                            (l.TessDeleteText)(raw);
                                            s
                                        };
                                        let valid = !token.is_empty()
                                            && !translate::chinese(&token)
                                            && (l.TessPageIteratorBoundingBox)(
                                                page, 3, &mut a, &mut b, &mut c, &mut d,
                                            ) != 0;
                                        if valid {
                                            if run.is_empty() {
                                                rect = (a, b, c, d)
                                            } else {
                                                rect = (
                                                    rect.0.min(a),
                                                    rect.1.min(b),
                                                    rect.2.max(c),
                                                    rect.3.max(d),
                                                );
                                                run.push(' ');
                                            }
                                            run.push_str(&token);
                                        }
                                        if !valid || last {
                                            if translate::foreign(&run, 0) {
                                                add(&mut out, std::mem::take(&mut run), rect)
                                            } else {
                                                run.clear()
                                            }
                                        }
                                        if last || (l.TessResultIteratorNext)(words, 3) == 0 {
                                            break;
                                        }
                                    }
                                    (l.TessResultIteratorDelete)(words);
                                }
                            }
                        }
                    }
                    if (l.TessResultIteratorNext)(it, 2) == 0 {
                        break;
                    }
                }
                (l.TessResultIteratorDelete)(it);
            }
            (l.TessBaseAPIClear)(self.api);
        }
        if !weak.is_empty() {
            if let Some(path) = self.backup_path.take() {
                self.backup = crate::paddle::Paddle::open(&path)
            }
            if let Some(backup) = &mut self.backup {
                weak.sort_by(|a, b| a.1.total_cmp(&b.1));
                for (index, confidence) in weak.into_iter().take(6) {
                    let item = &mut out[index];
                    if let Some((fresh, score)) = backup.recognize(frame, item.rect) {
                        if crate::paddle::improvement(&item.text, &fresh, score, confidence) {
                            item.text = fresh
                        }
                    }
                }
            }
        }
        out.retain(|line| {
            let (_, y, _, lh) = line.rect;
            !(lh < 22 && (y <= 2 || y + lh >= h - 5))
                && line.text.chars().count() > 1
                && !(lh >= 40
                    && line.text.len() < 12
                    && line.text.contains(']')
                    && line
                        .text
                        .chars()
                        .any(|c| matches!(c,'가'..='힣'|'ぁ'..='ヺ')))
                && !(lh >= 40 && line.text.split_whitespace().all(|v| v.chars().count() <= 1))
        });
        if self.lang <= 1 {
            self.join_headings(frame, &mut out);
            self.repair_rows(frame, &mut out);
        }
        Ok(out)
    }
    fn repair_rows(&mut self, frame: &Frame, lines: &mut Vec<Line>) {
        // A page may split a line around a link, syntax mark or a change of typeface.
        // Confirm it with a second read before expanding a paragraph over both parts.
        let mut budget = 10;
        for i in 0..lines.len() {
            if budget == 0 {
                break;
            }
            let (x, y, w, h) = lines[i].rect;
            if lines[i].text.is_empty() || h > 38 || translate::verbatim(&lines[i].text) {
                continue;
            }
            let candidate = (0..lines.len())
                .filter(|&j| {
                    let (a, b, c, d) = lines[j].rect;
                    !lines[j].text.is_empty()
                        && a >= x + w - 3 * h
                        && a > x
                        && a - x - w <= 2 * h
                        && (b - y).abs() <= h / 3
                        && (h - d).abs() <= h / 3
                        && w >= 5 * h
                        && c >= 5 * h
                        && w + c >= 20 * h
                        && c + w <= 3000
                        && !translate::verbatim(&lines[j].text)
                        && is_similar(lines[i].color, lines[j].color)
                })
                .min_by_key(|&j| lines[j].rect.0);
            if let Some(j) = candidate {
                let (a, b, c, d) = lines[j].rect;
                let bounds = (x, b.min(y), a + c - x, (b + d).max(y + h) - b.min(y));
                budget -= 1;
                if let Some(read) = self.focus_row(frame, bounds) {
                    let norm = |s: &str| {
                        s.chars()
                            .filter(char::is_ascii_alphanumeric)
                            .flat_map(char::to_lowercase)
                            .collect::<String>()
                    };
                    let left = norm(&lines[i].text);
                    let right = norm(&lines[j].text);
                    let check = norm(&read);
                    if left.len() >= 5
                        && right.len() >= 5
                        && check.starts_with(&left[..5])
                        && check.ends_with(&right[right.len() - 5..])
                        && check.len().abs_diff(left.len() + right.len()) <= 12
                    {
                        lines[i].rect = bounds;
                        lines[i].text = read;
                        lines[j].text.clear();
                    }
                }
            }
        }
        lines.retain(|l| !l.text.is_empty());
        // OCR on reduced-size screens can turn a dotted section number into a
        // price or part of a word. Re-read its complete line at native resolution.
        for line in lines.iter_mut() {
            let (_, _, w, h) = line.rect;
            if h > 24 || w > 460 || w < 40 || budget == 0 {
                continue;
            }
            let text = line
                .text
                .trim_start_matches([' ', '=', '*', '·', '・', '▪', '•']);
            if !text.as_bytes().first().is_some_and(u8::is_ascii_digit)
                || !text.contains('.')
                || !text.chars().any(|c| c.is_ascii_alphabetic())
            {
                continue;
            }
            if !text.split_whitespace().next().unwrap_or("").ends_with('.')
                && !line.text.starts_with(['=', '*', '·', '・', '▪', '•'])
            {
                continue;
            }
            budget -= 1;
            if let Some(retry) = self.focus_row(frame, line.rect) {
                if let Some(label) = confirmed_label(text, &retry) {
                    line.text = label.to_owned()
                }
            }
        }
    }
    fn join_headings(&mut self, frame: &Frame, lines: &mut Vec<Line>) {
        let mut attempts = 0;
        lines.sort_by_key(|l| (l.rect.1, l.rect.0));
        for i in 0..lines.len() {
            let (x, y, w, h) = lines[i].rect;
            if h < 32 || w < 2 * h || attempts >= 4 {
                continue;
            }
            let Some(j) = (i + 1..lines.len()).find(|&j| {
                let (a, b, _, d) = lines[j].rect;
                a > x + w
                    && a - x - w <= h * 3 / 2
                    && (b - y).abs() < h / 5
                    && (d - h).abs() < h / 4
                    && is_similar(lines[i].color, lines[j].color)
            }) else {
                continue;
            };
            let (x2, y2, w2, h2) = lines[j].rect;
            let r = (x, y.min(y2), x2 + w2 - x, (y + h).max(y2 + h2) - y.min(y2));
            if r.2 > 2600 {
                continue;
            }
            attempts += 1;
            if let Some(text) = self.focus_row(frame, r) {
                let norm = |s: &str| {
                    s.chars()
                        .filter(char::is_ascii_alphanumeric)
                        .flat_map(char::to_lowercase)
                        .collect::<String>()
                };
                let a = norm(&lines[i].text);
                let b = norm(&lines[j].text);
                let t = norm(&text);
                if a.len() >= 3
                    && b.len() >= 2
                    && t.starts_with(&a)
                    && t.ends_with(&b)
                    && t.len() <= a.len() + b.len() + 5
                {
                    lines[i].rect = r;
                    lines[i].text = text;
                    lines[j].text.clear();
                }
            }
        }
        lines.retain(|l| !l.text.is_empty());
    }
    fn focus_row(&mut self, f: &Frame, r: Area) -> Option<String> {
        let (x, y, w, h) = r;
        let sw = w + 32;
        let sh = h + 32;
        let mut buf = vec![255u8; (sw * sh) as usize];
        let bg = f.color(r);
        for row in 0..h {
            for col in 0..w {
                let i = ((y + row) * f.area.2 + x + col) as usize * 4;
                let diff = (0..3)
                    .map(|c| f.data[i + 2 - c].abs_diff((bg >> (c * 8)) as u8))
                    .max()
                    .unwrap_or_default();
                buf[((row + 16) * sw + col + 16) as usize] = 255 - diff.saturating_mul(2);
            }
        }
        let (sw, sh) = if h <= 24 {
            buf = enlarge(&buf, sw as usize, sh as usize);
            (sw * 3 / 2, sh * 3 / 2)
        } else {
            (sw, sh)
        };
        unsafe {
            let l = &self.lib;
            (l.TessBaseAPISetPageSegMode)(self.api, 7);
            (l.TessBaseAPISetImage)(self.api, buf.as_ptr(), sw, sh, 1, sw);
            let raw = (l.TessBaseAPIGetUTF8Text)(self.api);
            let result = if !raw.is_null() {
                let s = CStr::from_ptr(raw).to_string_lossy().trim().to_owned();
                (l.TessDeleteText)(raw);
                ((l.TessBaseAPIMeanTextConf)(self.api) >= 55).then_some(s)
            } else {
                None
            };
            (l.TessBaseAPIClear)(self.api);
            (l.TessBaseAPISetPageSegMode)(self.api, 11);
            result
        }
    }
}
fn confirmed_label<'a>(before: &str, retry: &'a str) -> Option<&'a str> {
    let start = retry.find(|c: char| c.is_ascii_digit())?;
    if start > 5 {
        return None;
    }
    let label = &retry[start..];
    let (index, title) = label.split_once(' ')?;
    if !index.ends_with('.')
        || !index.chars().all(|c| c.is_ascii_digit() || c == '.')
        || !title.chars().next().is_some_and(char::is_uppercase)
    {
        return None;
    }
    let digits = |s: &str| {
        s.chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .filter(char::is_ascii_digit)
            .collect::<String>()
    };
    let tail = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphabetic)
            .rev()
            .take(3)
            .collect::<String>()
            .to_lowercase()
    };
    let a = digits(before);
    let b = digits(index);
    let extra = a.strip_prefix(&b)?;
    let letters = |s: &str| s.chars().filter(char::is_ascii_alphabetic).count();
    if !extra.is_empty() && !(extra == "1" && b.len() >= 3 && letters(before) + 1 == letters(title))
    {
        return None;
    }
    if tail(before) != tail(title) || letters(before).abs_diff(letters(title)) > 1 {
        return None;
    }
    Some(label)
}
fn paragraphs(mut lines: Vec<Line>) -> Vec<Line> {
    fn separate(text: &str) -> bool {
        let t = text.trim_start_matches([' ', '•', '▪', '=', '·', '・', '*']);
        if t.chars().next().is_some_and(|c| c.is_ascii_digit()) && text != t {
            return true;
        }
        let label = t.split_whitespace().next().unwrap_or("");
        (label.ends_with('.')
            && label.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && label.chars().all(|x| x.is_ascii_digit() || x == '.'))
            || t.starts_with('#')
            || t.starts_with(">>>")
            || translate::verbatim(t)
            || t.contains(" = ")
            || t.contains("://")
            || t.contains(" # ")
    }
    lines.sort_by_key(|l| (l.rect.1, l.rect.0));
    // Even if the second OCR pass is inconclusive, do not draw a joined
    // paragraph across a separate box on either row.
    let siblings: Vec<_> = lines.iter().map(|l| l.rect).collect();
    let mut result: Vec<Line> = Vec::new();
    for line in lines {
        let (x, y, w, h) = line.rect;
        let mut joined = false;
        for prev in result.iter_mut().rev().take(15) {
            let (px, py, pw, ph) = prev.rect;
            let gap = y - py - ph;
            if gap >= 0
                && !separate(&line.text)
                && !separate(&prev.text)
                && !(ph <= prev.height * 2
                    && pw < h * 14
                    && prev.text.chars().next().is_some_and(char::is_uppercase)
                    && line.text.chars().next().is_some_and(char::is_uppercase))
                && gap <= h * 9 / 10
                && (px - x).abs() <= h
                && (prev.height - h).abs() <= h / 3
                && pw >= h * 9
                && w >= h * 2
                && pw * 2 >= w
                && prev.text.len() + line.text.len() < 530
                && !prev
                    .text
                    .ends_with(['.', '?', '!', ':', '。', '！', '？', ';'])
                && is_similar(prev.color, line.color)
            {
                let union = (x.min(px), py, (x + w).max(px + pw) - x.min(px), y + h - py);
                if siblings.iter().any(|&r| {
                    r != line.rect
                        && overlap(union, r) > overlap(prev.rect, r) + overlap(line.rect, r)
                }) {
                    continue;
                }
                prev.rect = union;
                if prev.text.ends_with('-')
                    && line.text.chars().next().is_some_and(char::is_lowercase)
                {
                    prev.text.pop();
                } else {
                    prev.text.push(' ');
                }
                prev.text.push_str(&line.text);
                joined = true;
                break;
            }
        }
        if !joined {
            result.push(line)
        }
    }
    for row in &mut result {
        restore_inline_symbol(&mut row.text);
    }
    result
}
// Some browser translations place an inline operator at the very end of a
// paragraph when switching back to the original. Only restore it if the label,
// an empty pair of brackets (sometimes read as zero) and the actual glyph agree.
fn restore_inline_symbol(text: &mut String) {
    for (name, symbol) in [
        ("equal sign", '='),
        ("plus sign", '+'),
        ("minus sign", '-'),
        ("percent sign", '%'),
    ] {
        if !text.ends_with(symbol) || text.matches(symbol).count() != 1 {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        for placeholder in [" () is ", " 0 is "] {
            if let Some(start) = lower.find(&format!("{name}{placeholder}")) {
                let a = start + name.len();
                text.pop();
                text.replace_range(a..a + placeholder.len(), &format!(" ({symbol}) is "));
                return;
            }
        }
    }
}
fn is_similar(a: u32, b: u32) -> bool {
    [0, 8, 16]
        .into_iter()
        .all(|n| ((a >> n) & 255).abs_diff((b >> n) & 255) < 22)
}
pub fn reading_order(lines: &mut [Line]) {
    if lines.len() < 4 {
        return;
    }
    let mid = (lines.iter().map(|l| l.rect.0 + l.rect.2).max().unwrap()
        + lines.iter().map(|l| l.rect.0).min().unwrap())
        / 2;
    if lines
        .iter()
        .all(|l| l.rect.0 >= mid || l.rect.0 + l.rect.2 <= mid)
        && lines.iter().filter(|l| l.rect.3 > l.height * 2).count() >= 2
    {
        lines.sort_by_key(|l| (l.rect.0 >= mid, l.rect.1, l.rect.0));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_mask_clips_to_window_on_another_monitor() {
        let mut data = [7; 4 * 4 * 3];
        let frame = (-200, 300, 4, 3);
        mask_controls(&mut data, frame, (-202, 301, 5, 4));
        for i in 0..12 {
            let hidden = i / 4 >= 1 && i % 4 < 3;
            assert_eq!(&data[i * 4..i * 4 + 4], &[if hidden { 255 } else { 7 }; 4]);
        }
        let before = data;
        mask_controls(&mut data, frame, (200, 250, 500, 100));
        assert_eq!(data, before);
        patch_pixels(&mut data, frame, (-3, -1, 9, 6), Some(&[7; 48]));
        assert_eq!(data, [7; 48]);
    }
    #[test]
    fn share_only_identical_captures_at_same_position() {
        let area = (10, 35, 2, 1);
        let mut pixels = [42; 8];
        let a = Frame::from_dib(area, &pixels, None);
        let b = Frame::from_dib(area, &pixels, Some(&a));
        assert!(Arc::ptr_eq(&a, &b));
        let moved = Frame::from_dib((11, 35, 2, 1), &pixels, Some(&a));
        assert!(!Arc::ptr_eq(&a, &moved));
        pixels[6] = 1;
        let changed = Frame::from_dib(area, &pixels, Some(&a));
        assert!(!Arc::ptr_eq(&a, &changed));
        assert_eq!(a.data[6], 42);
        assert_eq!(changed.data[6], 1);
    }
    #[test]
    fn detect_small_changes() {
        let f = Frame {
            area: (0, 0, 100, 80),
            data: vec![255; 32000],
        };
        let mut other = f.clone();
        other.data[4 * 1527] = 0;
        assert!(!f.same(&other, (20, 10, 20, 20)));
        assert!(f.same(&other, (0, 0, 10, 10)));
        assert_ne!(f.signature(), other.signature())
    }
    #[test]
    fn require_operator_evidence() {
        let mut s = "The equal sign 0 is used for assignment.=".to_string();
        restore_inline_symbol(&mut s);
        assert_eq!(s, "The equal sign (=) is used for assignment.");
        let mut amount = "The value 0 is not equal to 5.".to_string();
        restore_inline_symbol(&mut amount);
        assert_eq!(amount, "The value 0 is not equal to 5.");
    }
    #[test]
    fn gpu_hints_never_override_pixels() {
        let a = Frame {
            area: (0, 0, 300, 200),
            data: vec![255; 240000],
        };
        let mut b = a.clone();
        b.data[4 * (300 * 70 + 101)] = 0;
        assert_eq!(
            b.update_signature(&a.signature(), &[(96, 64, 20, 20)]),
            b.signature()
        );
        let mut labels = vec![Line {
            rect: (98, 65, 30, 20),
            height: 20,
            color: 0,
            text: "Error".into(),
            translated: "错误".into(),
        }];
        b.data[4 * (300 * 80 + 101)] = 0;
        a.track_hint(&b, &mut labels, 10);
        assert!(labels.is_empty());
    }
    #[test]
    fn chinese_and_english() {
        assert!(!translate::foreign("文件", 0));
        assert!(translate::foreign("Welcome!", 0));
        assert!(translate::foreign("設定", 2));
        assert!(translate::foreign("ログイン", 0))
    }
    #[test]
    fn changing_rows_and_scroll() {
        let mut frame = Frame {
            area: (0, 0, 100, 400),
            data: vec![0; 160000],
        };
        for y in 0..400 {
            frame.data[y * 400] = y as u8;
            frame.data[y * 400 + 1] = (y / 256) as u8;
            frame.data[y * 400 + 80] = (y % 251) as u8;
        }
        let line = Line {
            rect: (10, 200, 48, 20),
            height: 20,
            color: 0,
            text: "Move".into(),
            translated: String::new(),
        };
        let mut after = frame.clone();
        after.data.copy_within(40000.., 0);
        let (kept, bands) = carry(&after, &frame, &[line.clone()]).unwrap();
        let mut on_screen = vec![line.clone()];
        frame.track(&after, &mut on_screen);
        assert_eq!(on_screen[0].rect.1, 100);
        let mut revised = after.clone();
        revised.data[4 * (110 * 100 + 19)] ^= 1;
        after.track(&revised, &mut on_screen);
        assert!(on_screen.is_empty());
        assert_eq!(kept[0].rect.1, 100);
        assert!(bands[0].0 <= 300);
        let mut tiny = frame.clone();
        tiny.data[400 * 211 + 13] = 7;
        let (kept, bands) = carry(&tiny, &frame, &[line]).unwrap();
        assert!(kept.is_empty());
        assert_eq!(bands.len(), 1);
    }
    #[test]
    fn unchanged_buttons_survive_merged_crop() {
        let frame = Frame {
            area: (0, 0, 500, 100),
            data: vec![100; 500 * 100 * 4],
        };
        let make = |x, w, text: &str| Line {
            rect: (x, 20, w, 25),
            height: 25,
            color: 0,
            text: text.into(),
            translated: String::new(),
        };
        let old = [make(40, 80, "Docs"), make(161, 90, "Examples")];
        let mut fresh = vec![make(40, 211, "Docs 00 Examples")];
        restore_stable(&frame, &frame, &old, &mut fresh);
        assert_eq!(fresh, old);
    }
    #[test]
    fn changed_button_cannot_return_with_old_caption() {
        let original = Frame {
            area: (0, 0, 500, 100),
            data: vec![100; 500 * 100 * 4],
        };
        let line = Line {
            rect: (40, 20, 80, 25),
            height: 25,
            color: 0,
            text: "Save".into(),
            translated: "保存".into(),
        };
        let mut next = original.clone();
        next.data[(31 * 500 + 79) * 4] = 230;
        let mut fresh = Vec::new();
        restore_stable(&original, &next, &[line], &mut fresh);
        assert!(fresh.is_empty());
    }
    #[test]
    fn ordered_contents_do_not_merge() {
        let make = |y, t: &str| Line {
            rect: (55, y, 310, 20),
            height: 20,
            color: 0,
            text: t.into(),
            translated: String::new(),
        };
        let v = paragraphs(vec![make(12, "3.1.1. Numbers"), make(40, "3.1.2. Text")]);
        assert_eq!(v.len(), 2);
    }
    #[test]
    fn preserve_real_numbering() {
        assert_eq!(
            confirmed_label("312.1ext", "= 3.1.2. Text"),
            Some("3.1.2. Text")
        );
        assert_eq!(
            confirmed_label("313.Uists", "a 3.1.3. Lists"),
            Some("3.1.3. Lists")
        );
        assert_eq!(confirmed_label("2.1. Costs", "2.2. Costs"), None);
        assert_eq!(confirmed_label("3.1. Time", "3.1. Area"), None);
    }
    #[test]
    fn paragraph_never_covers_unrelated_box() {
        let line = |x, y, w, s: &str| Line {
            rect: (x, y, w, 25),
            height: 25,
            color: 0,
            text: s.into(),
            translated: String::new(),
        };
        let blocks = paragraphs(vec![
            line(579, 1231, 1197, "The interpreter acts as a calculator"),
            line(858, 1269, 902, "the operators and punctuation"),
            line(579, 1270, 243, "the syntax is"),
            line(579, 1308, 330, "grouping."),
        ]);
        for (i, b) in blocks.iter().enumerate() {
            assert!(blocks[..i].iter().all(|a| overlap(a.rect, b.rect) == 0));
        }
    }
    #[test]
    fn no_reuse_for_a_different_monitor() {
        let frame = Frame {
            area: (0, 0, 16, 10),
            data: vec![11; 640],
        };
        let mut moved = frame.clone();
        moved.area.0 = 16;
        assert!(carry(&moved, &frame, &[]).is_none());
    }
}
