use crate::{translate, wide, Result};
use std::{
    ffi::{c_void, CStr, CString},
    path::Path,
    ptr::null_mut,
    sync::{Arc, Mutex, OnceLock},
};
use windows_sys::Win32::{Foundation::*, System::LibraryLoader::*};
pub type Area = (i32, i32, i32, i32);
mod bands;
mod controls;
mod dib;
pub(crate) use dib::Dib;
mod japanese;
mod subtitles;
mod time_rows;
mod viewport;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ink: u32,
    pub log: Option<LogBand>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogBand {
    pub top: i32,
    pub step: i32,
    pub count: i32,
    pub left: i32,
    pub right: i32,
}
impl LogBand {
    // At 150% scale an observed 49.5 px pitch can round either way.
    // Compare both ends of the grid so a real layout change still wins.
    fn compatible(self, other: Self) -> bool {
        self.count == other.count
            && (self.left - other.left).abs() <= 3
            && (self.right - other.right).abs() <= 3
            && (self.step - other.step).abs() <= 1
            && (self.top - other.top).abs() <= self.step / 6
            && (self.top - other.top + (self.step - other.step) * (self.count - 1)).abs()
                <= self.step / 6
    }
    pub fn guard(self, y: i32) -> Area {
        (self.left, y - 1, self.right - self.left, self.step)
    }
}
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
    // Terminal cells have a measured foreground and hard bounds.
    pub cell: Option<Cell>,
    pub color: u32,
    pub height: i32,
}

// At fractional desktop scale the same glyphs can alternate between two
// different rasters on successive rows. Keep only previously translated
// variants. Compare every byte, including the blank space after the text.
#[derive(Default)]
pub struct LogHistory {
    grid: Option<(Area, LogBand)>,
    rows: std::collections::VecDeque<(Line, Vec<u8>)>,
}
impl LogHistory {
    // Ignore vertical padding only if it is completely solid. Retain a
    // background pixel so a changed background also invalidates a match.
    fn pattern(f: &Frame, band: LogBand, y: i32) -> Option<Vec<u8>> {
        let (x, top, w, h) = band.guard(y);
        let stride = f.area.2;
        if x < 0
            || top < 0
            || w <= 0
            || h <= 0
            || x + w > stride
            || top + h > f.area.3
            || w * h > 256_000
        {
            return None;
        }
        let row = |j: i32| {
            let start = ((j * stride + x) * 4) as usize;
            &f.data[start..start + (4 * w) as usize]
        };
        let bg = &row(top)[..4];
        let solid = |j: &i32| row(*j).chunks_exact(4).all(|p| p == bg);
        let first = (top..top + h).find(|j| !solid(j))?;
        let last = (first..top + h).rfind(|j| !solid(j))?;
        let mut bytes = Vec::with_capacity((4 + 4 * w * (last - first + 1)) as usize);
        bytes.extend_from_slice(bg);
        for j in first..=last {
            bytes.extend_from_slice(row(j));
        }
        Some(bytes)
    }

    pub fn remember(&mut self, f: &Frame, lines: &[Line]) {
        for l in lines {
            let Some(b) = l.cell.and_then(|c| c.log) else {
                continue;
            };
            if l.translated.is_empty() {
                continue;
            }
            let mut row = l.clone();
            let b = match self.grid {
                Some((a, old)) if a == f.area && old.compatible(b) => {
                    let slot = (l.rect.1 - b.top).div_euclid(b.step);
                    if !(0..old.count).contains(&slot)
                        || l.rect.0 < old.left
                        || l.rect.0 + l.rect.2 > old.right
                    {
                        continue;
                    }
                    row.rect.1 = old.top + slot * old.step;
                    row.rect.3 = old.step - 2;
                    row.cell.as_mut().unwrap().log = Some(old);
                    old
                }
                _ => {
                    self.grid = Some((f.area, b));
                    self.rows.clear();
                    b
                }
            };
            let Some(p) = Self::pattern(f, b, row.rect.1) else {
                continue;
            };
            if let Some(i) = self.rows.iter().position(|(_, bytes)| *bytes == p) {
                let (prior, _) = self.rows.remove(i).unwrap();
                if prior.translated != row.translated {
                    // Matching pixels alone cannot choose between two meanings.
                    row.translated.clear();
                }
            }
            // Upper bound on retained pixel buffers, even on wide displays.
            let mut bytes = self
                .rows
                .iter()
                .map(|(_, pixels)| pixels.capacity())
                .sum::<usize>()
                + p.capacity();
            while self.rows.len() >= 96 || bytes > 8 * 1024 * 1024 {
                let Some((_, pixels)) = self.rows.pop_front() else {
                    break;
                };
                bytes -= pixels.capacity();
            }
            self.rows.push_back((row, p));
        }
    }

    pub fn fill(&self, f: &Frame, out: &mut Vec<Line>) {
        let Some((area, b)) = self.grid else { return };
        if area != f.area || self.rows.is_empty() || !out.iter().any(|l| l.cell.is_some()) {
            return;
        }
        for i in 0..b.count {
            let y = b.top + i * b.step;
            let guard = b.guard(y);
            if out.iter().any(|l| {
                // A neighbouring row can overlap the guard by a few pixels
                // when its measured pitch rounded the opposite way.
                if let Some(other) = l.cell.and_then(|c| c.log).filter(|v| b.compatible(*v)) {
                    (l.rect.1 - other.top) / other.step == i
                } else {
                    overlap(l.rect, guard) > 0
                }
            }) {
                continue;
            }
            let Some(p) = Self::pattern(f, b, y) else {
                continue;
            };
            if let Some((matched, _)) = self
                .rows
                .iter()
                .rev()
                .find(|(line, bytes)| !line.translated.is_empty() && *bytes == p)
            {
                let mut row = matched.clone();
                row.rect.1 = y;
                out.push(row);
            }
        }
    }
}
// Clip in frame coordinates. A control may straddle two windows or monitors.
pub fn mask_controls(pixels: &mut [u8], area: Area, bar: Area) {
    let (x, y, w, h) = area;
    let (bx, by, bw, bh) = bar;
    let left = (bx - x).max(0);
    let right = (bx - x + bw).min(w);
    if right <= left {
        return;
    }
    for row in (by - y).max(0)..(by - y + bh).min(h) {
        pixels[(row * w + left) as usize * 4..(row * w + right) as usize * 4].fill(255);
    }
}
fn same_pixels(a: &[u8], b: &[u8]) -> bool {
    // The fourth byte is padding in a GDI capture. DXGI can supply a
    // different alpha byte for the same visible pixel.
    a == b
        || (a.len() == b.len()
            && a.chunks_exact(4)
                .zip(b.chunks_exact(4))
                .all(|(p, q)| p[..3] == q[..3]))
}
impl Frame {
    pub fn solid(&self) -> bool {
        // Include every pixel. A sampled signature can miss a tiny label.
        let n = self.data.len();
        n >= 4 && self.data[..n - 4] == self.data[4..]
    }
    pub fn same_image(&self, b: &Frame) -> bool {
        self.area == b.area && same_pixels(&self.data, &b.data)
    }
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
        Dib::default().frame(area, previous, bar)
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
    fn validation_rect(&self, line: &Line) -> Area {
        let Some(cell) = line.cell else {
            return line.rect;
        };
        let (x, y, w, h) = line.rect;
        if let Some(b) = cell.log {
            return b.guard(y);
        }
        let left = (x - 2).max(0);
        let top = (y - 1).max(0);
        (
            left,
            top,
            (x + w + 2).min(self.area.2) - left,
            (y + h + 1).min(self.area.3) - top,
        )
    }
    pub fn matches_line(&self, next: &Frame, line: &Line) -> bool {
        self.same(next, self.validation_rect(line))
    }
    pub(crate) fn same_at(&self, b: &Frame, r: Area, dy: i32) -> bool {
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
            same_pixels(&self.data[i..j], &b.data[dest..dest + (j - i)])
        })
    }
    // A log may scroll inside a fixed dashboard. A frame-wide scroll hint
    // cannot locate repeated messages, especially when the OCR reply is late.
    // Match the complete text column, including blank space after the message.
    pub fn project_logs(&self, next: &Frame, lines: &[Line], out: &mut Vec<Line>) {
        if self.area != next.area {
            return;
        }
        let mut occupied = std::collections::HashSet::new();
        // Prefer a verified translation in its original slot before searching
        // for copies. Identical glyphs can have different contextual meanings.
        for line in lines {
            let Some(b) = line.cell.and_then(|c| c.log) else {
                continue;
            };
            if self.matches_line(next, line) && occupied.insert((b.left, line.rect.1)) {
                out.push(line.clone());
            }
        }
        let mut moved = std::collections::BTreeMap::new();
        for line in lines {
            let Some(b) = line.cell.and_then(|c| c.log) else {
                continue;
            };
            let source = b.guard(line.rect.1);
            for i in 0..b.count {
                let y = b.top + i * b.step;
                let key = (b.left, y);
                if occupied.contains(&key) || !self.same_at(next, source, y - line.rect.1) {
                    continue;
                }
                let chosen = moved.entry(key).or_insert(Some(line));
                if chosen.is_some_and(|p| p.translated != line.translated) {
                    *chosen = None;
                }
            }
        }
        for ((_, y), line) in moved {
            if let Some(line) = line {
                let mut placed = line.clone();
                placed.rect.1 = y;
                out.push(placed);
            }
        }
    }
    pub fn track(&self, next: &Frame, boxes: &mut Vec<Line>) {
        self.track_hint(next, boxes, 0)
    }
    pub fn track_hint(&self, next: &Frame, boxes: &mut Vec<Line>, hint: i32) {
        if self.area != next.area {
            boxes.clear();
            return;
        }
        let mut logs = vec![];
        self.project_logs(next, boxes, &mut logs);
        let mut shift = None;
        boxes.retain_mut(|b| {
            if b.cell.is_some_and(|c| c.log.is_some()) {
                return false;
            }
            let guard = self.validation_rect(b);
            if self.same(next, guard) {
                return true;
            }
            if hint != 0 && self.same_at(next, guard, hint) {
                b.rect.1 += hint;
                return true;
            }
            let dy = *shift.get_or_insert_with(|| scroll_offset(next, self));
            if dy == 0 || !self.same_at(next, guard, dy) {
                return false;
            }
            b.rect.1 += dy;
            true
        });
        boxes.extend(logs);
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
        let mut samples = [(0u32, 0u32); 256];
        let mut len = 0usize;
        let step = ((w + 31) / 32).max(1) as usize;
        for cx in (x..x + w).step_by(step) {
            for cy in [y - 1, y + h, y, y + h - 1] {
                if len >= samples.len() {
                    break;
                }
                let i = 4 * (cy.clamp(0, fh - 1) * fw + cx.clamp(0, fw - 1)) as usize;
                let b = self.data[i] as u32;
                let g = self.data[i + 1] as u32;
                let red = self.data[i + 2] as u32;
                samples[len] = (g * 6 + red * 3 + b, red | (g << 8) | (b << 16));
                len += 1;
            }
        }
        if len == 0 {
            return 0xffffff;
        }
        samples[..len].sort_unstable();
        samples[len / 2].1
    }
    // Tight bounds for a short label or a fragmented row on a uniform panel.
    fn ink_bounds(&self, (x, y, w, h): Area) -> Option<Area> {
        if x < 0 || y < 0 || w <= 0 || h <= 0 || x + w > self.area.2 || y + h > self.area.3 {
            return None;
        }
        let bg = self.color((x, y, w, h)).to_le_bytes();
        let (mut left, mut top, mut right, mut bottom) = (x + w, y + h, x, y);
        for row in y..y + h {
            for col in x..x + w {
                let i = ((row * self.area.2 + col) * 4) as usize;
                if (0..3).any(|c| self.data[i + 2 - c].abs_diff(bg[c]) > 42) {
                    left = left.min(col);
                    top = top.min(row);
                    right = right.max(col + 1);
                    bottom = bottom.max(row + 1);
                }
            }
        }
        (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
    }
    // In multilingual mode one Hangul word may be split at each syllable.
    // Only remove breaks on a uniform single line if every visible wide gap
    // agrees with a break already reported by OCR.
    fn hangul_spacing(&self, line: &mut Line) {
        let (x, y, w, h) = line.rect;
        let text = line.text.trim_end_matches(['.', '!', '?']);
        if !(12..=56).contains(&h)
            || w > 1600
            || x < 0
            || y < 0
            || x + w > self.area.2
            || y + h > self.area.3
            || !text.chars().all(|c| matches!(c, '가'..='힣' | ' '))
            || text
                .split_whitespace()
                .filter(|s| s.chars().count() == 1)
                .nth(1)
                .is_none()
        {
            return;
        }
        let chars: Vec<_> = text.chars().filter(|c| *c != ' ').collect();
        let count = chars.len() as i32;
        let bg = self.color(line.rect).to_le_bytes();
        let mut gaps = Vec::new();
        let mut blank = 0;
        for col in x..x + w {
            let ink = (y..y + h).any(|row| {
                let i = ((row * self.area.2 + col) * 4) as usize;
                (0..3).any(|c| self.data[i + 2 - c].abs_diff(bg[c]) >= 42)
            });
            if ink {
                if blank * 5 >= h * 2 && col - blank > x {
                    gaps.push(col - x - blank / 2);
                }
                blank = 0;
            } else {
                blank += 1;
            }
        }
        let spaces = text.matches(' ').count();
        if gaps.is_empty() || gaps.len() >= spaces {
            return;
        }
        let space = h / 3;
        let width = w
            - (gaps.len() as i32) * space
            - if text.len() < line.text.len() {
                h / 4
            } else {
                0
            };
        if count < 3 || width * 4 < count * h * 3 || width * 4 > count * h * 5 {
            return;
        }
        let mut splits = Vec::new();
        let mut n = 0;
        for word in text.split_whitespace() {
            n += word.chars().count() as i32;
            splits.push(n);
        }
        let mut result = String::new();
        let mut start = 0;
        for (i, gap) in gaps.into_iter().enumerate() {
            let at = (gap - space / 2 - i as i32 * space) * count;
            let end = (at + width / 2) / width;
            if end <= start
                || end >= count
                || !splits.contains(&end)
                || (at - end * width).abs() * 3 > width
            {
                return;
            }
            result.extend(&chars[start as usize..end as usize]);
            result.push(' ');
            start = end;
        }
        result.extend(&chars[start as usize..]);
        result.push_str(&line.text[text.len()..]);
        line.text = result;
    }
    // Check only the narrow strip beyond the OCR box. A tiny mark at
    // baseline height is a reason to read again, never to insert a period.
    fn period_candidate(&self, r: Area, text: &str) -> Option<Area> {
        let (x, y, w, h) = r;
        if !(10..=64).contains(&h)
            || w > 2400
            || !text.ends_with(|c: char| c.is_ascii_alphabetic())
            || text.split_whitespace().nth(3).is_none()
        {
            return None;
        }
        let extra = h / 3;
        let mut mark = self.ink_bounds((x + w, y, extra, h))?;
        if h > 24 && mark.0 == x + w {
            // A downscaled box may clip the final letter. Look for a clear
            // gap after that stroke before testing the small trailing mark.
            let gap = (1..extra).find(|&d| self.ink_bounds((x + w + d, y, 1, h)).is_none())?;
            mark = self.ink_bounds((x + w + gap, y, extra - gap, h))?;
        }
        let (col, row, width, height) = mark;
        // Some glyph boxes stop exactly at the baseline. A comma may
        // continue below it, so require two clear rows beneath the mark.
        let clipped = row + height == y + h
            && (y + h + 2 > self.area.3 || self.ink_bounds((col, y + h, width, 2)).is_some());
        if col <= x + w
            || row < y + h / 2
            || clipped
            || width > (h / 5).max(2)
            || height > (h / 5).max(2)
            || width * height < 2
        {
            return None;
        }
        Some((x, y, w + extra, h))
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
impl Native {
    // Work on a copy so gathering word bounds never advances the line iterator.
    // Tesseract edges here are left, top, right, bottom in OCR raster pixels.
    unsafe fn words(&self, line: Ptr) -> Vec<(String, Area)> {
        let cursor = (self.TessResultIteratorCopy)(line);
        let mut words = Vec::new();
        if cursor.is_null() {
            return words;
        }
        loop {
            let page = (self.TessResultIteratorGetPageIterator)(cursor);
            let last = (self.TessPageIteratorIsAtFinalElement)(page, 2, 3) != 0;
            let raw = (self.TessResultIteratorGetUTF8Text)(cursor, 3);
            let (mut x, mut y, mut r, mut b) = (0, 0, 0, 0);
            let mut text = String::new();
            if !raw.is_null() {
                if (self.TessPageIteratorBoundingBox)(page, 3, &mut x, &mut y, &mut r, &mut b) != 0
                {
                    text = CStr::from_ptr(raw).to_string_lossy().trim().to_owned();
                }
                (self.TessDeleteText)(raw);
            }
            words.push((text, (x, y, r, b)));
            if last || (self.TessResultIteratorNext)(cursor, 3) == 0 {
                break;
            }
        }
        (self.TessResultIteratorDelete)(cursor);
        words
    }
}
fn separate_buttons(words: &[(String, Area)]) -> bool {
    static CFG: std::sync::LazyLock<crate::config::Config> =
        std::sync::LazyLock::new(Default::default);
    (2..=10).contains(&words.len())
        && words.windows(2).all(|w| {
            let (_, y, r, b) = w[0].1;
            let (x, v, _, d) = w[1].1;
            x - r >= (b - y).max(d - v) && (v - y).abs() <= (d - v).max(b - y) / 2
        })
        && words.iter().all(|(t, _)| {
            t.chars().all(|c| c.is_ascii_alphabetic())
                && translate::known(t, &CFG).is_some_and(|z| translate::chinese(&z))
        })
}
fn mixed_words(words: Vec<(String, Area)>, mut add: impl FnMut(String, Area)) {
    let mut run = String::new();
    let mut rect = (0, 0, 0, 0);
    for (token, bounds) in words.into_iter().chain([(String::new(), (0, 0, 0, 0))]) {
        if token.is_empty() || translate::chinese(&token) {
            if translate::foreign(&run, 0) && mixed_phrase(&run) {
                add(std::mem::take(&mut run), rect);
            } else {
                run.clear();
            }
            continue;
        }
        let (a, b, c, d) = bounds;
        if run.is_empty() {
            rect = bounds;
        } else {
            rect = (rect.0.min(a), rect.1.min(b), rect.2.max(c), rect.3.max(d));
            run.push(' ');
        }
        run.push_str(&token);
    }
}
// The secondary ONNX recognizer is only needed on low-confidence Latin
// labels. Its session is independent of Tesseract, but needs exclusive
// access for inference. Share one per screen reader across all its strips.
type Secondary = Arc<OnceLock<Option<Mutex<crate::paddle::Paddle>>>>;
fn secondary<'a>(session: &'a Secondary, root: &Path) -> Option<&'a Mutex<crate::paddle::Paddle>> {
    session
        .get_or_init(|| crate::paddle::Paddle::open(&root.join("paddle")).map(Mutex::new))
        .as_ref()
}
pub struct Reader {
    helpers: Vec<bands::Helper>,
    single_reader: bool,
    directory: std::path::PathBuf,
    last_result: Vec<Line>,
    pictures: std::collections::VecDeque<(Arc<Frame>, Vec<Line>)>,
    backup: Secondary,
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
    let inset = if w >= 800 {
        stride / 5 / 4 * 4
    } else if w >= 320 {
        16 * 4
    } else {
        0
    };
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
        n < 2
            && (covered * 5 < area_of(b.rect) * 4
                || (n == 1
                    && covered < area_of(b.rect)
                    && !old.same(frame, b.rect)
                    && restored.iter().any(|p| {
                        overlap(p.rect, b.rect) * 5 > area_of(p.rect) * 3
                            && (b.rect.0 + 5 < p.rect.0
                                || b.rect.0 + b.rect.2 > p.rect.0 + p.rect.2 + 5)
                    })))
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
fn changed_bands(frame: &Frame, same: &[bool]) -> Vec<(i32, i32)> {
    let (_, _, w, h) = frame.area;
    let stride = w as usize * 4;
    // Keep the wide margin on panels and photos. A full-width blank gutter
    // lets us stop short of the neighbouring log entry or line of text.
    let blank = |y: i32| {
        if y < 0 || y + 6 > h {
            return false;
        }
        let start = y as usize * stride;
        let end = start + 6 * stride;
        frame.data[start..end - 4] == frame.data[start + 4..end]
    };
    let mut bands: Vec<(i32, i32)> = vec![];
    let mut y = 0;
    while y < h {
        if same[y as usize] {
            y += 1;
            continue;
        }
        let a = (y - if blank(y - 10) { 10 } else { 32 }).max(0);
        while y < h && !same[y as usize] {
            y += 1;
        }
        let b = (y + if blank(y + 4) { 10 } else { 32 }).min(h);
        if let Some(last) = bands.last_mut().filter(|p| p.1 >= a) {
            last.0 = last.0.min(a);
            last.1 = last.1.max(b);
        } else {
            bands.push((a, b));
        }
    }
    bands
}
// A scroll thumb moves in the opposite direction to the text. Recognize
// only one unbroken, constant-color strip with blank margins on both sides.
// Its width, height, horizontal location and color must match on both frames.
fn scroll_thumb(f: &Frame) -> Option<(usize, usize, usize, [u8; 3])> {
    let stride = f.area.2 as usize * 4;
    if stride < 320 * 4 {
        return None;
    }
    let (mut left, mut right, mut height) = (16, 0, 0);
    let mut fill = None;
    let mut ended = false;
    for row in f.data.chunks_exact(stride) {
        let edge = &row[stride - 64..];
        if edge[..12] != edge[4..16] || edge[..3] != edge[60..63] {
            return None;
        }
        let mut ink = false;
        let mut gap = false;
        for (x, p) in edge.chunks_exact(4).enumerate().skip(4) {
            if p[..3] == edge[..3] {
                gap |= ink;
            } else {
                if gap || ended || fill.is_some_and(|c: [u8; 3]| p[..3] != c) {
                    return None;
                }
                fill = Some([p[0], p[1], p[2]]);
                ink = true;
                left = left.min(x);
                right = right.max(x);
            }
        }
        if ink {
            height += 1;
        } else if height > 0 {
            ended = true;
        }
    }
    if height < 24 || right <= left || right - left > 10 {
        return None;
    }
    Some((left, right, height, fill?))
}

// A panel appearing beside an existing control can invalidate the entire
// horizontal strip. Split only across an unbroken gutter on both frames,
// with an exact pixel comparison of the half we intend to keep.
fn changed_area(frame: &Frame, old: &Frame, lines: &[Line], a: i32, b: i32, offset: i32) -> Area {
    let width = frame.area.2;
    let full = (0, a, width, b - a);
    if offset != 0 || width < 560 || b - a < 40 {
        return full;
    }
    let stride = (width * 4) as usize;
    for fraction in [2, 1, 3] {
        let cut = ((width * fraction / 4 + 16) / 32) * 32;
        if lines.iter().any(|line| {
            let (x, y, w, h) = line.rect;
            y < b && y + h > a && x < cut && x + w > cut
        }) {
            continue;
        }
        let gutter = |f: &Frame| {
            let start = (cut - 20) as usize * 4;
            let fill = &f.data[a as usize * stride + start..][..4];
            f.data[a as usize * stride..b as usize * stride]
                .chunks_exact(stride)
                .all(|row| {
                    let gap = &row[start..start + 40 * 4];
                    &gap[..4] == fill && gap[..gap.len() - 4] == gap[4..]
                })
        };
        if !gutter(frame) || !gutter(old) {
            continue;
        }
        let left = (0, a, cut, b - a);
        let right = (cut, a, width - cut, b - a);
        if old.same_at(frame, left, 0) {
            return right;
        }
        if old.same_at(frame, right, 0) {
            return left;
        }
    }
    full
}

fn carry(frame: &Frame, old: &Frame, lines: &[Line]) -> Option<(Vec<Line>, Vec<Area>)> {
    if frame.area != old.area {
        return None;
    }
    let (_, _, w, h) = frame.area;
    let stride = w as usize * 4;
    let offset = scroll_offset(frame, old);
    let rail = offset != 0 && scroll_thumb(frame).is_some_and(|c| scroll_thumb(old) == Some(c));
    let exclude = if rail {
        12 * 4
    } else if w >= 800 && offset != 0 {
        32 * 4
    } else {
        0
    };
    // Keep a sticky header only through the last proven full-width blank
    // row of the unchanged prefix. Never cut through a previous glyph.
    let mut header = 0;
    if offset != 0 {
        for (i, (cur, prev)) in frame
            .data
            .chunks_exact(stride)
            .zip(old.data.chunks_exact(stride))
            .take(h as usize / 3)
            .enumerate()
        {
            if cur != prev {
                break;
            }
            if cur[..stride - 4] == cur[4..] {
                header = i as i32 + 1;
            }
        }
        if !lines.iter().any(|l| l.rect.1 + l.rect.3 <= header)
            || lines
                .iter()
                .any(|l| l.rect.1 < header && l.rect.1 + l.rect.3 > header)
        {
            header = 0;
        }
    }
    let displacement = |l: &Line| if l.rect.1 < header { 0 } else { offset };
    let mut same = vec![false; h as usize];
    let mut keep = Vec::new();
    same[..header as usize].fill(true);
    for y in header..h {
        let from = y - offset;
        if from < header || from >= h {
            continue;
        }
        let a = y as usize * stride;
        let b = from as usize * stride;
        let body = stride - exclude;
        same[y as usize] = same_pixels(&frame.data[a..a + body], &old.data[b..b + body])
            && (exclude == 0
                || rail
                || same_pixels(
                    &frame.data[a + body..a + stride],
                    &old.data[b + body..b + stride],
                )
                || same_pixels(
                    &frame.data[a + body..a + stride],
                    &old.data[a + body..a + stride],
                ));
    }
    if offset == 0 && same.iter().all(|x| *x) {
        return Some((lines.to_vec(), vec![]));
    }
    let mut bands = changed_bands(frame, &same);
    for (start, end) in &mut bands {
        loop {
            let initial = (*start, *end);
            for l in lines {
                let offset = displacement(l);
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
    // Expanding a changed band to enclose entire glyphs can make it touch
    // the next band. Read their union once instead of rescanning the page.
    let mut merged: Vec<(i32, i32)> = Vec::with_capacity(bands.len());
    for (a, b) in bands {
        if let Some(p) = merged.last_mut().filter(|p| p.1 >= a) {
            p.1 = p.1.max(b);
        } else {
            merged.push((a, b));
        }
    }
    let bands = merged;
    // A scroll and an edit can expose two margins, a new row and a
    // changed line at once. Keep the extra passes only for small strips.
    let changed = bands.iter().map(|(a, b)| b - a).sum::<i32>();
    if bands.len() > 6 || changed * 2 >= h || (bands.len() > 3 && changed * 4 > h) {
        return None;
    }
    let areas: Vec<_> = bands
        .into_iter()
        .map(|(a, b)| changed_area(frame, old, lines, a, b, offset))
        .collect();
    for l in lines {
        let offset = displacement(l);
        let top = l.rect.1 + offset;
        let bottom = top + l.rect.3;
        if offset != 0 && top < header {
            if bottom > header && header > 0 {
                return None;
            }
            continue;
        }
        let dest = (l.rect.0, top, l.rect.2, l.rect.3);
        if top >= 0 && bottom <= h && !areas.iter().any(|&area| overlap(area, dest) > 0) {
            let mut m = l.clone();
            if !old.same_at(frame, l.rect, offset) {
                return None;
            }
            m.rect.1 = top;
            keep.push(m);
        }
    }
    Some((keep, areas))
}
// A narrow selection or a changed strip can span an entire 4K display.
// Keep its small glyphs even when the display as a whole needs downsampling.
// Split tall documents only through a full-width gutter. Each piece must
// keep the same OCR scale as the complete document.
fn picture_bands(f: &Frame) -> Vec<(i32, i32)> {
    let (_, _, w, h) = f.area;
    if w < 96
        || h < 980
        || w * h < 950_000
        || ocr_scale(w, h) != (3, 2)
        || std::thread::available_parallelism().map_or(true, |n| n.get() < 8)
    {
        return vec![];
    }
    let mut bands = vec![];
    let mut start = 0;
    let count = (h / 400).clamp(2, 4);
    for i in 1..count {
        let mid = h * i / count;
        let radius = h / (count * 3);
        let mut run = 0;
        let mut best = None;
        for y in mid - radius..mid + radius {
            let p = (y * w * 4) as usize;
            let row = &f.data[p..p + (4 * w) as usize];
            // Ignore a narrow frame and JPEG quantization on flat paper.
            let bg = &row[32..35];
            if row[32..row.len() - 32].chunks_exact(4).all(|v| {
                v[0].abs_diff(bg[0])
                    .max(v[1].abs_diff(bg[1]))
                    .max(v[2].abs_diff(bg[2]))
                    <= 16
            }) {
                run += 1;
                if run >= 16 && best.is_none_or(|b: i32| (y - 8 - mid).abs() < (b - mid).abs()) {
                    best = Some(y - 8);
                }
            } else {
                run = 0;
            }
        }
        if let Some(end) = best {
            bands.push((start, end));
            start = end;
        }
    }
    bands.push((start, h));
    bands
}
fn ocr_scale(w: i32, h: i32) -> (i32, i32) {
    let pixels = i64::from(w) * i64::from(h);
    if pixels <= 1_000_000 || (w.max(h) <= 2560 && pixels <= 4_400_000) {
        (3, 2)
    } else if w >= 3200 && h >= 120 && pixels > 2_000_000 {
        (2, 3)
    } else {
        (1, 1)
    }
}

// Tesseract returns exclusive right and bottom edges. Round outwards so a
// fractional edge does not leave a stroke outside the translated rectangle.
fn ocr_rect((a, b, c, d): Area, w: i32, h: i32, (num, den): (i32, i32)) -> Area {
    let x = (a * den / num).max(0);
    let y = (b * den / num).max(0);
    let width = ((c * den + num - 1) / num).min(w) - x;
    let height = ((d * den + num - 1) / num).min(h) - y;
    (x, y, width, height)
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Row,
    Native,
    Detail,
    Handle,
    Wide,
    Hangul,
}
// Three repeating Catmull-Rom phases for a 3:2 pixel-center resize.
fn enlarge(input: &[u8], width: usize, height: usize, horizontal_only: bool) -> Vec<u8> {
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
    if horizontal_only {
        return tmp;
    }
    let mut out = vec![0; w * h];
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
fn recognition_model(lang: usize, available: impl Fn(&str) -> bool) -> &'static str {
    // On mixed desktops the Latin script model reads English controls and
    // the other scripts help reject icons and surrounding Chinese text.
    // Translation still follows the selected language via foreign().
    const DESKTOP: &str = "Latin+jpn+kor+chi_sim";
    match lang {
        0 => DESKTOP,
        1 if DESKTOP.split('+').all(available) => DESKTOP,
        1 => "eng",
        2 => "jpn",
        3 => "kor",
        4 => "deu",
        5 => "fra",
        _ => "spa",
    }
}
impl Reader {
    pub fn new(root: &Path, lang: usize) -> Result<Self> {
        // Keep the secondary recognizer cold until a low-confidence row
        // actually needs a second opinion.
        Self::with_backup(root, lang, Secondary::default())
    }
    pub fn set_single_reader(&mut self, enabled: bool) {
        if enabled {
            self.helpers.clear();
        }
        self.single_reader = enabled;
    }
    fn with_backup(root: &Path, lang: usize, backup: Secondary) -> Result<Self> {
        unsafe {
            let lib = Native::load(root)?;
            let api = (lib.TessBaseAPICreate)();
            if api.is_null() {
                return Err("无法创建识字服务。".into());
            }
            let reader = Self {
                helpers: vec![],
                single_reader: false,
                directory: root.to_owned(),
                last_result: vec![],
                pictures: Default::default(),
                backup,
                lib,
                api,
                lang,
                previous: None,
            };
            let model = CString::new(recognition_model(lang, |name| {
                root.join("tessdata")
                    .join(format!("{name}.traineddata"))
                    .is_file()
            }))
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
        self.pictures.clear();
        // Keep only the finished OCR output. Translation, user terms and
        // context are still applied for the current request in the pipeline.
        if let Some((old, _)) = &mut self.previous {
            if Arc::ptr_eq(old, &f) || old.same_image(&f) {
                *old = f;
                return Ok(self.last_result.clone());
            }
        }
        let (x, y, w, h) = f.area;
        let reuse = self
            .previous
            .as_ref()
            .and_then(|(old, lines)| carry(&f, old, lines));
        let mut lines = if let Some((mut kept, bands)) = reuse {
            let mut complete = true;
            for (left, start, width, height) in bands {
                let end = start + height;
                let raw = &f.data[(w * 4 * start) as usize..(w * 4 * end) as usize];
                let data = if w == width {
                    raw.to_vec()
                } else {
                    let mut data = Vec::with_capacity((width * height * 4) as usize);
                    for row in raw.chunks_exact((w * 4) as usize) {
                        data.extend_from_slice(
                            &row[(left * 4) as usize..((left + width) * 4) as usize],
                        );
                    }
                    data
                };
                let crop = Frame {
                    area: (x + left, y + start, width, height),
                    data,
                };
                if crop.solid() {
                    continue;
                }
                let mut added = self.read_raw(&crop)?;
                if added.iter().any(|l| {
                    (start > 0 && l.rect.1 <= 2)
                        || (end < h && l.rect.1 + l.rect.3 >= end - start - 2)
                        || (left > 0 && l.rect.0 <= 2)
                        || (left + width < w && l.rect.0 + l.rect.2 >= width - 2)
                }) {
                    complete = false;
                    break;
                }
                for l in &mut added {
                    l.rect.0 += left;
                    l.rect.1 += start;
                }
                kept.extend(added);
            }
            if complete {
                kept
            } else {
                self.read_complete(&f)?
            }
        } else {
            self.read_complete(&f)?
        };
        if let Some((old, prior)) = &self.previous {
            if old.area == f.area {
                restore_stable(old, &f, prior, &mut lines);
            }
        }
        let mut result = self.finish(&f, lines.clone());
        if let Some((old, _)) = &self.previous {
            let mut verified = vec![];
            old.project_logs(&f, &self.last_result, &mut verified);
            for line in &mut result {
                let Some(b) = line.cell.and_then(|c| c.log) else {
                    continue;
                };
                // The old glyphs and the space following them must be identical.
                // Small OCR box jitter is allowed only after the pixel proof.
                if let Some(prev) = verified.iter().find(|p| {
                    (p.rect.1 - line.rect.1).abs() <= 2
                        && (p.rect.0 - line.rect.0).abs() <= 3
                        && (p.rect.2 - line.rect.2).abs() <= b.step / 2
                }) {
                    line.text.clone_from(&prev.text);
                    line.translated.clone_from(&prev.translated);
                    // Re-reading identical glyphs may move the left edge by
                    // a pixel. Keep the proven box only in the same grid.
                    if prev.cell.and_then(|c| c.log) == Some(b) && prev.rect.1 == line.rect.1 {
                        line.rect = prev.rect;
                    }
                }
            }
        }
        self.last_result = result.clone();
        self.previous = Some((f, lines));
        Ok(result)
    }
    pub fn forget_frame(&mut self) {
        self.last_result.clear();
        self.pictures.clear();
        self.previous = None;
    }
    // A page can alternate between a large poster and several thumbnails.
    // Reuse only pixel-identical crops. Locations are applied by the caller.
    pub fn read_picture(&mut self, root: &Path, f: Arc<Frame>) -> Result<Vec<Line>> {
        self.last_result.clear();
        self.previous = None;
        if let Some(i) = self.pictures.iter().position(|(old, _)| {
            old.area.2 == f.area.2 && old.area.3 == f.area.3 && same_pixels(&old.data, &f.data)
        }) {
            let item = self.pictures.remove(i).unwrap();
            let rows = item.1.clone();
            self.pictures.push_back(item);
            return Ok(rows);
        }
        let rows = self.picture_lines(root, &f)?;
        const LIMIT: usize = 40 * 1024 * 1024;
        if f.data.len() <= LIMIT {
            let mut bytes = f.data.len()
                + self
                    .pictures
                    .iter()
                    .map(|(p, _)| p.data.len())
                    .sum::<usize>();
            while bytes > LIMIT || self.pictures.len() >= 16 {
                bytes -= self.pictures.pop_front().unwrap().0.data.len();
            }
            self.pictures.push_back((f, rows.clone()));
        }
        Ok(rows)
    }
    fn picture_lines(&mut self, root: &Path, f: &Frame) -> Result<Vec<Line>> {
        let h = f.area.3;
        // On a textured photograph, local color normalization amplifies
        // background grain. Keep the native luminance and resolution.
        let mut colors = [0u32; 4096];
        for p in f.data.chunks_exact(4).step_by(53) {
            let [b, g, r] = [p[0], p[1], p[2]].map(|v| usize::from(v >> 4));
            colors[b * 256 + g * 16 + r] += 1;
        }
        let (common, _, _) = colors.select_nth_unstable_by(4, |a, b| b.cmp(a));
        let samples = f.data.len().div_ceil(4 * 53);
        if (common.iter().sum::<u32>() as usize) * 5 < samples * 3 {
            return Ok(paragraphs(self.read_bitmap(f, true)?));
        }
        let mut bands = picture_bands(f);
        if bands.len() < 2 {
            return Ok(paragraphs(self.read_raw(f)?));
        }
        let limit = self.available_readers();
        if limit == 1 {
            return Ok(paragraphs(self.read_raw(f)?));
        }
        // Merge adjacent pieces when there is no room for all readers.
        // The resulting cuts are still at verified full-width gutters.
        while bands.len() > limit {
            let i = (0..bands.len() - 1)
                .min_by_key(|&i| bands[i + 1].1 - bands[i].0)
                .unwrap();
            let bottom = bands.remove(i + 1).1;
            bands[i].1 = bottom;
        }
        let Some(mut lines) = self.read_bands(root, f, &bands) else {
            return Ok(paragraphs(self.read_raw(f)?));
        };
        lines.retain(|l| l.rect.1 >= 0 && l.rect.1 + l.rect.3 <= h);
        Ok(paragraphs(lines))
    }
    pub fn read(&mut self, frame: &Frame) -> Result<Vec<Line>> {
        let lines = self.read_raw(frame)?;
        Ok(self.finish(frame, lines))
    }
    fn finish(&mut self, frame: &Frame, mut lines: Vec<Line>) -> Vec<Line> {
        let mut fixed = if self.lang <= 1 {
            crate::terminal::extract(frame, &mut lines, |r| self.focus_row(frame, r))
        } else {
            vec![]
        };
        let mut result = paragraphs(lines);
        if !fixed.is_empty() {
            result.append(&mut fixed);
            result.sort_by_key(|l| (l.rect.1, l.rect.0));
        }
        result
    }
    pub fn read_raw(&mut self, frame: &Frame) -> Result<Vec<Line>> {
        self.read_bitmap(frame, false)
    }
    fn read_bitmap(&mut self, frame: &Frame, photo: bool) -> Result<Vec<Line>> {
        let (_, _, w, h) = frame.area;
        let native =
            photo || self.lang == 2 && plain_column(frame, true).is_some_and(|height| height >= 20);
        self.raster(frame, photo, if native { (1, 1) } else { ocr_scale(w, h) })
    }
    fn raster(&mut self, frame: &Frame, photo: bool, (num, den): (i32, i32)) -> Result<Vec<Line>> {
        let (_, _, w, h) = frame.area;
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
        let color_detail = colorful || color_edges(&gray, &frame.data, w as usize);
        let mixed = !color_detail && !photo && has_mixed_polarity(&gray, w as usize, h as usize);
        // Resolve chromatic strokes before sampling. Mixed panels at 150%
        // desktop scale are normalized after downsampling, as before.
        if !photo && (color_detail || num >= den && mixed) {
            normalize_local_blocks(&mut gray, w as usize, h as usize, Some(&frame.data));
        }
        if num >= den && !photo && self.lang <= 1 {
            controls::hide_graphics(frame, &mut gray);
        }
        let view = if !photo && self.lang <= 2 && !mixed && !color_detail {
            // Small Japanese punctuation benefits from the full page margins
            // in the dedicated language model.
            viewport::plain(&gray, w, h, den).filter(|v| self.lang != 2 || !v.block || v.native)
        } else {
            None
        };
        let (x0, y0, width, height) = if let Some(v) = &view {
            viewport::compact(&mut gray, w, v.area);
            v.area
        } else {
            (0, 0, w, h)
        };
        let (num, den) = if num > den && view.as_ref().is_some_and(|v| v.native) {
            (1, 1)
        } else {
            (num, den)
        };
        let sw = width * num / den;
        let sh = height * num / den;
        let bounds_in_frame = |bounds| {
            let (x, y, bw, bh) = ocr_rect(bounds, width, height, (num, den));
            (x + x0, y + y0, bw, bh)
        };
        if num < den {
            // Downsample 150% desktop pixels. Use weighted samples instead of discarding
            // thin strokes. Keep the inverse transform tied to the actual raster size.
            let mut small = vec![0u8; (sw * sh) as usize];
            for oy in 0..sh {
                let y = (oy * 3 / 2) as usize;
                let wy = if oy % 2 == 0 { 2 } else { 1 };
                let a = &gray[y * width as usize..];
                let b = &a[width as usize..];
                for ox in 0..sw {
                    let x = (ox * 3 / 2) as usize;
                    let wx = if ox % 2 == 0 { 2 } else { 1 };
                    let top = wx * a[x] as i32 + (3 - wx) * a[x + 1] as i32;
                    let bottom = wx * b[x] as i32 + (3 - wx) * b[x + 1] as i32;
                    small[(oy * sw + ox) as usize] = ((top * wy + bottom * (3 - wy) + 4) / 9) as u8;
                }
            }
            gray = small;
            if mixed {
                normalize_local_blocks(&mut gray, sw as usize, sh as usize, None);
            }
        } else if num > den {
            gray = enlarge(&gray, width as usize, height as usize, false)
        }
        let mut out = vec![];
        let mut weak = Vec::new();
        let mut small_japanese = Vec::new();
        let mut short_words = Vec::new();
        let mut lone_conf = 100.;
        // Sparse mode can split continuous Japanese sentences and isolated
        // syllables into disconnected fragments. Use block mode only after
        // checking gutters, alignment and uniform line height.
        let column = if !photo && matches!(self.lang, 0 | 2 | 3) {
            column_rows(frame, self.lang != 0)
        } else {
            None
        };
        let block = column.is_some() || view.as_ref().is_some_and(|v| v.block);
        unsafe {
            let l = &self.lib;
            (l.TessBaseAPISetPageSegMode)(self.api, if block { 6 } else { 11 });
            (l.TessBaseAPISetImage)(self.api, gray.as_ptr(), sw, sh, 1, sw);
            (l.TessBaseAPISetSourceResolution)(self.api, if num > den { 144 } else { 96 });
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
                            if self.lang <= 1 {
                                clean_english_ocr(&mut text);
                            }
                            let add = |out: &mut Vec<Line>, text: String, bounds: Area| {
                                let rect @ (_, _, width, height) = bounds_in_frame(bounds);
                                if width > 4 && height >= 5 {
                                    out.push(Line {
                                        rect,
                                        text,
                                        cell: None,
                                        translated: String::new(),
                                        color: frame.color(rect),
                                        height,
                                    });
                                }
                            };
                            if translate::foreign(&text, self.lang) && text.chars().count() <= 520 {
                                lone_conf = (l.TessResultIteratorConfidence)(it, 2);
                                let buttons = if self.lang <= 1
                                    && text.len() <= 96
                                    && text.contains(' ')
                                    && text.chars().all(|c| c.is_ascii_alphabetic() || c == ' ')
                                {
                                    let words = l.words(it);
                                    (separate_buttons(&words)
                                        && words
                                            .iter()
                                            .map(|w| w.0.as_str())
                                            .eq(text.split_whitespace()))
                                    .then_some(words)
                                } else {
                                    None
                                };
                                if let Some(words) = buttons {
                                    for (word, bounds) in words {
                                        add(&mut out, word, bounds);
                                    }
                                } else {
                                    let k = out.len();
                                    add(&mut out, text, (a, b, c, d));
                                    if let Some(line) = out.get(k) {
                                        let conf = lone_conf;
                                        if matches!(self.lang, 0 | 2)
                                            && conf < 88.
                                            && line.height <= 20
                                            && line.text.chars().any(|c| matches!(c, 'ぁ'..='ヺ'))
                                            && line.text.chars().count() >= 8
                                            && !line.text.bytes().any(|c| c.is_ascii_alphabetic())
                                        {
                                            small_japanese.push((line.rect, conf));
                                        }
                                        if self.lang <= 1
                                            && (conf < 74.
                                                || (line.height <= 17 || colorful) && conf < 85.)
                                            && crate::paddle::eligible(frame, line.rect)
                                            && crate::paddle::candidate(&line.text)
                                            // These shapes get a separate native-size
                                            // text check in filter_icons below.
                                            && !controls::graphic(frame, line)
                                        {
                                            weak.push((k, conf));
                                        }
                                    }
                                }
                            } else if self.lang == 1 && controls::possible_english_button(&text) {
                                // A toolbar arrow can be recognized as a single
                                // kana or Hangul glyph. Defer to the icon check.
                                add(&mut out, text, (a, b, c, d));
                            } else if self.lang <= 1
                                && translate::chinese(&text)
                                && translate::has_latin_pair(&text)
                            {
                                // Limit the cover to foreign word boxes, leaving adjacent Chinese labels untouched.
                                mixed_words(l.words(it), |s, bounds| {
                                    if self.lang == 1
                                        && (!s.is_ascii() || !translate::foreign(&s, 1))
                                    {
                                        return;
                                    }
                                    if s.eq_ignore_ascii_case("si") {
                                        if short_words.len() < 4 {
                                            short_words.push(bounds_in_frame(bounds));
                                        }
                                    } else {
                                        add(&mut out, s, bounds);
                                    }
                                });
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
            if let Some(mut backup) =
                secondary(&self.backup, &self.directory).and_then(|net| net.lock().ok())
            {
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
        for rect in short_words {
            let (x, y, w, h) = rect;
            if w >= 5 && h >= 6 && w <= 3 * h && h <= 96 {
                let top = (y - h / 3).max(0);
                let crop = (x, top, w, y + h - top);
                if let Some(s) = self
                    .focus_row(frame, crop)
                    .filter(|s| s.to_lowercase() == "sí")
                {
                    out.push(Line {
                        rect: crop,
                        text: s,
                        translated: String::new(),
                        cell: None,
                        height: h,
                        color: frame.color(crop),
                    });
                }
            }
        }
        if matches!(self.lang, 0 | 2 | 3) {
            if out.len() <= 1
                && (out.is_empty()
                    || lone_conf < 68.
                    || out[0].text.chars().any(|c| matches!(c, 'ァ'..='ヺ'))
                        && out[0].text.chars().any(|c| c.is_ascii_digit()))
                && h <= 180
                && w <= 960
            {
                self.retry_label(frame, &mut out);
            }
            if self.lang != 2 {
                self.repair_hangul(frame, &mut out);
            }
            if self.lang != 3 {
                if let Some(rects) = column.as_deref() {
                    japanese::recover_controls(self, frame, rects, &mut out);
                }
                let mut punctuation_checks = 3;
                small_japanese.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
                let mut verification_budget = 4;
                for line in &mut out {
                    join_japanese(&mut line.text);
                    let weak = small_japanese
                        .iter()
                        .take(2)
                        .any(|&(rect, _)| rect == line.rect);
                    japanese::verify(self, frame, line, &mut verification_budget, weak);
                    if punctuation_checks > 0
                        && line.text.ends_with(|c: char| matches!(c, 'ぁ'..='ヺ'))
                    {
                        if let Some(crop) = japanese_stop(frame, line) {
                            punctuation_checks -= 1;
                            if let Some(mut check) = self.focus_text(frame, crop, Focus::Native) {
                                join_japanese(&mut check);
                                if check.strip_suffix('。') == Some(&line.text) {
                                    line.text = check;
                                    line.rect = crop;
                                }
                            }
                        }
                    }
                    if self.lang == 0 && line.text.starts_with(|c: char| matches!(c, '가'..='힣'))
                    {
                        frame.hangul_spacing(line);
                    }
                }
            }
        }
        out.retain(|line| {
            let (_, y, width, lh) = line.rect;
            !(lh < 22 && (y <= 2 || y + lh >= h - 5))
                && line.text.chars().count() > 1
                && !panel_border(&line.text, width, lh)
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
            self.check_small_details(frame, &mut out);
            controls::filter_icons(self, frame, &mut out);
            subtitles::repair(self, frame, &mut out);
            time_rows::repair(self, frame, &mut out);
            self.join_headings(frame, &mut out);
            self.repair_rows(frame, &mut out);
            controls::recover(self, frame, &mut out);
            out.sort_by_key(|r| (r.rect.1, r.rect.0));
        }
        Ok(out)
    }
    // A missing slash or a bracket in an extension can change a handle or
    // file name. Require a second reading, agreeing on all remaining text.
    fn check_small_details(&mut self, f: &Frame, lines: &mut [Line]) {
        let mut budget = 5;
        let mut large_budget = lines.len().clamp(2, 10);
        for l in lines {
            if budget == 0 && large_budget == 0 {
                break;
            }
            let small = l.height <= 24 && l.rect.2 <= 1200;
            let remaining = if small {
                &mut budget
            } else {
                &mut large_budget
            };
            if *remaining == 0 {
                continue;
            }
            let s = &l.text;
            let tag = s.starts_with(['r', 'u'])
                && !s.contains('/')
                && s.ends_with(" ago")
                && s.contains(['·', '・', '•', '.', '-']);
            let path = s.starts_with("export ")
                && s.rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.len() <= 6 && ext.contains(['|', '[', ']']));
            if !small || (!tag && !path) {
                if let Some(crop) = f.period_candidate(l.rect, s) {
                    *remaining -= 1;
                    if self
                        .focus_text(f, crop, Focus::Native)
                        .as_deref()
                        .and_then(|v| v.strip_suffix('.'))
                        == Some(s.as_str())
                    {
                        l.text.push('.');
                        l.rect = crop;
                    }
                }
                continue;
            }
            budget -= 1;
            let (x, y, w, h) = l.rect;
            let (crop, mode) = if tag && h <= 14 {
                ((x - 1, y - 1, w + 2, h + 2), Focus::Handle)
            } else {
                (l.rect, Focus::Detail)
            };
            let Some(mut fresh) = self.focus_text(f, crop, mode) else {
                continue;
            };
            clean_english_ocr(&mut fresh);
            if tag {
                let mut with_slash = s.clone();
                with_slash.insert(1, '/');
                if translate::post_separator(&with_slash).as_deref() == Some(fresh.as_str()) {
                    l.text = fresh;
                }
            } else if crate::paddle::repaired_extension(s, &fresh)
                && fresh
                    .strip_prefix("export ")
                    .is_some_and(|v| !v.contains(char::is_whitespace))
            {
                l.text = fresh;
            }
        }
    }
    fn retry_label(&mut self, f: &Frame, lines: &mut Vec<Line>) {
        let (_, _, w, h) = f.area;
        let Some(r @ (x, y, rw, rh)) = f.ink_bounds((0, 0, w, h)) else {
            return;
        };
        if x < 2
            || y < 2
            || x + rw > w - 2
            || y + rh > h - 2
            || !(8..=68).contains(&rh)
            || rw < rh
            || rw > rh * 10
        {
            return;
        }
        let cfg = crate::config::Config {
            lang: self.lang,
            ..Default::default()
        };
        for mode in [Focus::Native, Focus::Wide] {
            if mode == Focus::Wide && (rw > rh * 6 || self.lang == 3) {
                break;
            }
            let Some(s) = self.focus_text(f, r, mode) else {
                continue;
            };
            if !translate::known(&s, &cfg).is_some_and(|v| translate::chinese(&v) && v != s) {
                continue;
            }
            if mode == Focus::Wide && !s.chars().any(|c| matches!(c, 'ァ'..='ヺ')) {
                continue;
            }
            lines.clear();
            lines.push(Line {
                rect: r,
                text: s,
                translated: String::new(),
                cell: None,
                height: rh,
                color: f.color(r),
            });
            break;
        }
    }
    // Sparse page segmentation occasionally divides the left-hand syllables
    // of one Korean line into half-height boxes. Require the suffix to agree
    // exactly before replacing any such fragments.
    fn repair_hangul(&mut self, f: &Frame, lines: &mut Vec<Line>) {
        let hangul = |c: char| matches!(c, '가'..='힣');
        let mut budget = 4;
        for i in 0..lines.len() {
            let (x, y, w, h) = lines[i].rect;
            if budget == 0
                || !(10..=56).contains(&h)
                || w > 1400
                || !lines[i].text.starts_with(hangul)
                || lines[i].text.chars().filter(|&c| hangul(c)).count() < 3
            {
                continue;
            }
            let left = (x - 3 * h).max(0);
            let strip = (left, y, x + w - left, h);
            let mut fragments = Vec::new();
            for (j, b) in lines.iter().enumerate() {
                if i == j || b.text.is_empty() || overlap(b.rect, strip) == 0 {
                    continue;
                }
                let (a, v, c, d) = b.rect;
                if a < left
                    || a >= x
                    || a + c > x + w
                    || v < y - 2
                    || v + d > y + h + 2
                    || d * 4 > h * 3
                    || b.text.chars().any(|ch| ch.is_numeric())
                {
                    fragments.clear();
                    break;
                }
                fragments.push(j);
            }
            if fragments.is_empty() {
                continue;
            }
            let Some((a, _, _, _)) = f.ink_bounds(strip) else {
                continue;
            };
            if a <= left || x - a < h / 2 {
                continue;
            }
            let r = (a, y, x + w - a, h);
            budget -= 1;
            let Some(candidate) = self.focus_text(f, r, Focus::Hangul) else {
                continue;
            };
            let compact = |s: &str| s.split_whitespace().collect::<String>();
            let clean = compact(&candidate);
            let suffix = compact(&lines[i].text);
            let Some(prefix) = clean.strip_suffix(&suffix) else {
                continue;
            };
            let n = prefix.chars().count() as i32;
            if !(1..=4).contains(&n) || !prefix.chars().all(hangul) || (x - a - n * h).abs() > h / 2
            {
                continue;
            }
            for j in fragments {
                lines[j].text.clear();
            }
            lines[i].rect = r;
            lines[i].text = candidate;
        }
        lines.retain(|l| !l.text.is_empty());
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
        self.focus_text(f, r, Focus::Row)
    }
    fn focus_text(&mut self, f: &Frame, r: Area, mode: Focus) -> Option<String> {
        let min_conf = match mode {
            Focus::Row => 55,
            Focus::Detail | Focus::Handle => 84,
            Focus::Native | Focus::Wide => 78,
            Focus::Hangul => 80,
        };
        let (_, _, fw, fh) = f.area;
        let x = r.0.clamp(0, fw.max(0));
        let y = r.1.clamp(0, fh.max(0));
        let w = (r.0 + r.2).clamp(x, fw.max(0)) - x;
        let h = (r.1 + r.3).clamp(y, fh.max(0)) - y;
        if w <= 0 || h <= 0 || (x + w) > fw || (y + h) > fh {
            return None;
        }
        let sw = w + 32;
        let sh = h + 32;
        let mut buf = vec![255u8; (sw * sh) as usize];
        let bg = f.color((x, y, w, h));
        for row in 0..h {
            for col in 0..w {
                let i = ((y + row) * f.area.2 + x + col) as usize * 4;
                let diff = (0..3)
                    .map(|c| f.data[i + 2 - c].abs_diff((bg >> (c * 8)) as u8))
                    .max()
                    .unwrap_or_default();
                let ink = if matches!(mode, Focus::Native | Focus::Detail | Focus::Handle) {
                    diff
                } else {
                    diff.saturating_mul(2)
                };
                buf[((row + 16) * sw + col + 16) as usize] = 255 - ink;
            }
        }
        let (sw, sh) = if mode == Focus::Detail {
            let mut large = Vec::with_capacity(buf.len() * 4);
            for row in buf.chunks_exact(sw as usize) {
                let start = large.len();
                for &p in row {
                    large.extend([p, p]);
                }
                large.extend_from_within(start..);
            }
            buf = large;
            (sw * 2, sh * 2)
        } else if mode == Focus::Wide {
            // Half-width kana need wider strokes, not extra space between
            // characters. Keep the white border and every ink column.
            let sw = tighten_gaps(&mut buf, sw as usize, h as usize) as i32;
            buf = enlarge(&buf, sw as usize, sh as usize, true);
            (sw * 3 / 2, sh)
        } else if h <= 24 && matches!(mode, Focus::Row | Focus::Handle) {
            buf = enlarge(&buf, sw as usize, sh as usize, false);
            (sw * 3 / 2, sh * 3 / 2)
        } else {
            (sw, sh)
        };
        self.read_row_buffer(&buf, sw, sh, min_conf)
    }
    fn read_row_buffer(&mut self, buf: &[u8], sw: i32, sh: i32, min_conf: i32) -> Option<String> {
        if sw <= 0 || sh <= 0 || (sw as usize).checked_mul(sh as usize)? != buf.len() {
            return None;
        }
        unsafe {
            let l = &self.lib;
            (l.TessBaseAPISetPageSegMode)(self.api, 7);
            (l.TessBaseAPISetImage)(self.api, buf.as_ptr(), sw, sh, 1, sw);
            let raw = (l.TessBaseAPIGetUTF8Text)(self.api);
            let result = if !raw.is_null() {
                let s = CStr::from_ptr(raw).to_string_lossy().trim().to_owned();
                (l.TessDeleteText)(raw);
                ((l.TessBaseAPIMeanTextConf)(self.api) >= min_conf).then_some(s)
            } else {
                None
            };
            (l.TessBaseAPIClear)(self.api);
            (l.TessBaseAPISetPageSegMode)(self.api, 11);
            result
        }
    }
}
fn tighten_gaps(buf: &mut Vec<u8>, stride: usize, h: usize) -> usize {
    let mut gaps = 0;
    let mut keep = vec![true; stride];
    for x in 16..stride - 16 {
        if buf[x..].iter().step_by(stride).all(|&p| p == 255) {
            gaps += 1;
            keep[x] = gaps <= (h / 6).max(1);
        } else {
            gaps = 0;
        }
    }
    let mut i = 0;
    buf.retain(|_| {
        i += 1;
        keep[(i - 1) % stride]
    });
    keep.into_iter().filter(|v| *v).count()
}
// Use block segmentation only for compact labels on a uniform background.
// Keep the sparse layout path for cards, icons, columns and mixed panels.
fn plain_column(f: &Frame, single: bool) -> Option<i32> {
    column_rows(f, single)?.into_iter().map(|r| r.3).min()
}
fn column_rows(f: &Frame, single: bool) -> Option<Vec<Area>> {
    let (_, _, w, h) = f.area;
    if !(32..=1450).contains(&w) || !(18..=380).contains(&h) {
        return None;
    }
    let stride = 4 * w as usize;
    let background = &f.data[..3];
    let mut rows: Vec<Area> = vec![];
    for (y, row) in f.data.chunks_exact(stride).enumerate() {
        if &row[..3] != background || &row[stride - 4..stride - 1] != background {
            return None;
        }
        let foreground = |p: &[u8]| (0..3).any(|c| p[c].abs_diff(background[c]) > 38);
        let Some(left) = row.chunks_exact(4).position(foreground) else {
            continue;
        };
        let right = w - row.chunks_exact(4).rev().position(foreground).unwrap() as i32;
        let (x, y) = (left as i32, y as i32);
        if x < 2 || right > w - 2 {
            return None;
        }
        if let Some(r) = rows.last_mut().filter(|r| y - r.1 - r.3 <= 3) {
            let end = (r.0 + r.2).max(right);
            r.0 = r.0.min(x);
            r.2 = end - r.0;
            r.3 = y + 1 - r.1;
        } else {
            rows.push((x, y, right - x, 1));
            if rows.len() > 7 {
                return None;
            }
        }
    }
    // Rows of full-width glyphs have similar ink heights. Preserve the
    // sparse pass for uneven Latin ascenders, accents and descenders.
    let shortest = rows.iter().map(|r| r.3).min().unwrap_or(0);
    (rows.len() >= if single { 1 } else { 2 }
        && rows.iter().all(|&r| {
            (10..=52).contains(&r.3)
                && r.2 >= r.3
                && (r.0 - rows[0].0).abs() <= r.3 / 2
                && r.3 - shortest <= shortest / 4
                && single_label(f, r)
        }))
    .then_some(rows)
}
// A gap as wide as a full glyph can separate controls on a common baseline.
fn single_label(f: &Frame, (x, y, w, h): Area) -> bool {
    let mut gap = 0;
    for col in x..x + w {
        if (y..y + h).any(|v| {
            let i = ((v * f.area.2 + col) * 4) as usize;
            (0..3).any(|c| f.data[i + c].abs_diff(f.data[c]) > 38)
        }) {
            gap = 0;
        } else {
            gap += 1;
            if gap >= h {
                return false;
            }
        }
    }
    true
}
fn japanese_stop(f: &Frame, line: &Line) -> Option<Area> {
    let (x, y, w, h) = line.rect;
    if !(12..=48).contains(&h) || w < 4 * h || w > 1200 {
        return None;
    }
    let extra = h / 2;
    let (_, top, width, height) = f.ink_bounds((x + w, y, extra, h))?;
    (top >= y + h / 2 && width <= h / 3 && height <= h / 3).then_some((x, y, w + extra, h))
}
// Tesseract's multilingual mode inserts spaces between Japanese tokens.
// Keep Latin words, quantities and Korean spacing intact.
fn join_japanese(s: &mut String) {
    if !s.contains(' ') || !s.chars().any(|c| matches!(c, 'ぁ'..='ヺ'|'ｦ'..='ﾝ')) {
        return;
    }
    let jp = |c: char| matches!(c, 'ぁ'..='ヿ'|'ｦ'..='ﾟ'|'\u{3400}'..='\u{9fff}'|'。'|'、'|'！'|'？'|'「'|'」');
    let digit = |c: char| c.is_ascii_digit();
    // Preserve the gap between a single kana and a digit. The icon
    // detector uses this boundary to verify compact solid shapes.
    let japanese_only = !s.chars().any(|c| c.is_ascii_alphabetic())
        && s.chars().filter(|&c| jp(c)).nth(1).is_some();
    let mut result = String::with_capacity(s.len());
    for part in s.split_whitespace() {
        if !result.is_empty()
            && !(result.ends_with(jp) && (part.starts_with(jp) || part.starts_with(['?', '!'])))
            && !(japanese_only
                && (result.ends_with(jp) && part.starts_with(digit)
                    || result.ends_with(digit) && part.starts_with(jp)))
        {
            result.push(' ');
        }
        result.push_str(part);
    }
    *s = result;
    if s.ends_with(['?', '!']) && s.chars().rev().nth(1).is_some_and(jp) {
        let mark = s.pop().unwrap();
        s.push(if mark == '?' { '？' } else { '！' });
    }
}
fn clean_english_ocr(s: &mut String) {
    // Apply OCR-only repairs to unambiguous prose, never to typed input,
    // file names, shell variables or single-letter UI labels.
    if s.starts_with("l'Il ") || s.starts_with("l'll ") || s.starts_with("I'Il ") {
        s.replace_range(..4, "I'll");
    } else if s.ends_with(" ago") {
        if let Some(t) = translate::post_separator(s) {
            *s = t;
        }
    } else if s.starts_with("export ") {
        // Preserve the variable, separators and case. Some OCR engines
        // insert a space between the dot and slash in a relative path.
        if let Some((var, path)) = s[7..].split_once("=. /") {
            if !var.is_empty()
                && !path.is_empty()
                && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !path.contains(char::is_whitespace)
            {
                s.remove(7 + var.len() + 2);
            }
        }
    } else if (s.starts_with("l ") || s.starts_with("| ") || s.starts_with("lf "))
        && s.split_whitespace().nth(3).is_some()
    {
        let next = s.split_whitespace().nth(1).unwrap_or_default();
        let pronoun = matches!(
            next,
            "am" | "was"
                | "have"
                | "can"
                | "will"
                | "need"
                | "want"
                | "would"
                | "do"
                | "don't"
                | "can't"
                | "could"
                | "couldn't"
                | "didn't"
                | "haven't"
                | "hadn't"
                | "wouldn't"
                | "shouldn't"
                | "won't"
                | "wasn't"
                | "just"
        ) || (next.len() >= 5
            && next.ends_with("ed")
            && next.chars().all(|c| c.is_ascii_lowercase()));
        let condition = matches!(
            next,
            "the" | "a" | "an" | "you" | "your" | "we" | "this" | "that" | "it" | "there"
        );
        if ((s.starts_with("| ") || s.starts_with("l ")) && pronoun)
            || (s.starts_with("lf ") && condition)
        {
            s.replace_range(..1, "I");
        }
    }
}
fn mixed_phrase(text: &str) -> bool {
    // A short unit or identifier beside Chinese text is not a button.
    text.chars().filter(|c| c.is_alphabetic()).nth(2).is_some()
        || matches!(
            text.trim().to_lowercase().as_str(),
            "go" | "no" | "ok" | "sí" | "si" | "ja"
        )
}
// A small colored control on an otherwise neutral page can disappear during
// grayscale conversion. Look for repeated strong chroma-only edges.
fn color_edges(gray: &[u8], bgra: &[u8], stride: usize) -> bool {
    if stride < 8 {
        return false;
    }
    // Subpixel font smoothing can also produce these edges on gray pages.
    // Require a saturated field extending above and below at least one side.
    let dy = stride * 4;
    let panel = |i: usize| {
        let p = &bgra[4 * i..4 * i + 3];
        p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) > 64
            && [i - dy, i + dy]
                .into_iter()
                .all(|j| (0..3).all(|c| p[c].abs_diff(bgra[j * 4 + c]) <= 12))
    };
    let mut hits = 0;
    let mut first = 0;
    for i in (0..gray.len().saturating_sub(4)).step_by(29) {
        if i < dy
            || i + dy + 4 >= gray.len()
            || gray[i].abs_diff(gray[i + 4]) > 20
            || i % stride >= stride - 4
        {
            continue;
        }
        let offset = i * 4;
        if (0..3).any(|c| bgra[offset + c].abs_diff(bgra[offset + 16 + c]) > 72)
            && (panel(i) || panel(i + 4))
        {
            if i - first > stride * 48 {
                hits = 0;
            }
            if hits == 0 {
                first = i;
            }
            hits += 1;
            if hits >= 8 {
                return true;
            }
        }
    }
    false
}
// Long panel outlines and separators can be read as a handful of letters.
// A text box this sparse must not cover a whole row of unrelated controls.
fn panel_border(s: &str, w: i32, h: i32) -> bool {
    if w < 256 || w < h * 8 || !s.is_ascii() {
        return false;
    }
    let letters = s.bytes().filter(|b| !b.is_ascii_whitespace()).count() as i32;
    w * 2 > letters * 3 * h
}
fn has_mixed_polarity(gray: &[u8], w: usize, h: usize) -> bool {
    if w < 120 || h < 64 {
        return false;
    }
    let mut dark_blocks = 0usize;
    let mut light_blocks = 0usize;
    let mut total = 0usize;
    let mut samples = [0u8; 168];
    for by in (0..h).step_by(32) {
        let bottom = (by + 32).min(h);
        for bx in (0..w).step_by(40) {
            let right = (bx + 40).min(w);
            let mut len = 0usize;
            for y in (by..bottom).step_by(3) {
                for &v in gray[y * w + bx..y * w + right].iter().step_by(3) {
                    if len >= samples.len() {
                        break;
                    }
                    samples[len] = v;
                    len += 1;
                }
            }
            if len == 0 {
                continue;
            }
            samples[..len].sort_unstable();
            let base = samples[len / 2];
            if base < 95 {
                dark_blocks += 1;
            } else if base > 160 {
                light_blocks += 1;
            }
            total += 1;
        }
    }
    // On large pages a contrasting toolbar can be a tiny fraction of the
    // frame. Still require several blocks, not just isolated dark glyphs.
    let needed = total.div_ceil(10).min(12);
    needed > 0 && dark_blocks >= needed && light_blocks >= needed
}
fn normalize_local_blocks(gray: &mut [u8], w: usize, h: usize, bgra: Option<&[u8]>) {
    fn distance(p: &[u8], bg: &[u8; 4]) -> i32 {
        p[0].abs_diff(bg[0])
            .max(p[1].abs_diff(bg[1]))
            .max(p[2].abs_diff(bg[2])) as i32
    }
    // Keep luminance in the high byte. Its median still selects the background
    // while retaining the actual colour for text of almost equal luminance.
    let mut samples = [0u32; 168];
    for by in (0..h).step_by(32) {
        let bottom = (by + 32).min(h);
        for bx in (0..w).step_by(40) {
            let right = (bx + 40).min(w);
            let mut len = 0usize;
            for y in (by..bottom).step_by(3) {
                for x in (bx..right).step_by(3) {
                    let i = y * w + x;
                    let v = gray[i];
                    samples[len] = u32::from_le_bytes(match bgra {
                        Some(p) => [p[4 * i], p[4 * i + 1], p[4 * i + 2], v],
                        None => [v; 4],
                    });
                    len += 1;
                }
            }
            samples[..len].sort_unstable();
            let base = samples[len / 2].to_le_bytes()[3] as i32;
            // Only a dominant, nearly uniform colour can support either ink
            // polarity. Keep the directional filter on textures and edges.
            // A saturated stroke on a gradient can lie exactly at the median
            // luminance. Either quartile can still establish the background.
            let bg = [len / 2, len / 4, len * 3 / 4]
                .into_iter()
                .map(|i| samples[i].to_le_bytes())
                .find(|bg| {
                    samples[..len]
                        .iter()
                        .filter(|s| distance(&s.to_le_bytes(), bg) <= 12)
                        .count()
                        * 5
                        >= len * 3
                });
            let contrast = (base.max(255 - base) * 3 / 4).clamp(78, 150);
            for y in by..bottom {
                for (x, v) in gray[y * w + bx..y * w + right].iter_mut().enumerate() {
                    let diff = if let Some(bg) = bg {
                        let delta = (base - *v as i32).abs();
                        if let Some(p) = bgra {
                            // Suppress small colour shifts from gradients and
                            // subpixel rendering. Strong chroma can rescue a
                            // stroke that disappears in grayscale.
                            let i = 4 * (y * w + bx + x);
                            let channel = distance(&p[i..], &bg);
                            if channel > delta + 48 {
                                delta.max((channel - 12) * 2 / 3)
                            } else {
                                delta
                            }
                        } else {
                            delta
                        }
                    } else if base > 125 {
                        base - *v as i32
                    } else {
                        *v as i32 - base
                    };
                    *v = (255 - (diff - 6).max(0) * 255 / contrast).clamp(0, 255) as u8;
                }
            }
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
                    && line.text.chars().next().is_some_and(char::is_uppercase)
                    && (translate::countdown(&prev.text).is_some()
                        || (prev.text.chars().next().is_some_and(char::is_uppercase)
                            && (pw < h * 14
                        // A short, larger heading can be wider than the first
                        // body line. Do not join a new capitalized sentence.
                        || (prev.height * 5 >= h * 6
                            && gap * 2 >= h
                            && !prev.text.ends_with([',', '-', '–', '—', '/'])
                            && prev.text.split_whitespace().count() <= 7)))))
                && gap <= h * 9 / 10
                && (px - x).abs() <= h
                && (prev.height - h).abs() <= h / 3
                && pw >= h * 9
                && w >= h * 2
                && pw * 2 >= w
                && prev.text.len() + line.text.len() < 530
                && (!prev
                    .text
                    .ends_with(['.', '?', '!', ':', '。', '！', '？', ';'])
                    || ((prev.text.ends_with(" e.g.") || prev.text.ends_with(" i.e."))
                        && line
                            .text
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_lowercase())))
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
    // A late batch can contain earlier paragraphs. Start in visual order
    // even for two lines, and allow slight baseline jitter within a row.
    lines.sort_by_key(|l| (l.rect.1, l.rect.0));
    if lines.iter().any(|l| l.cell.is_some()) {
        return;
    }
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        while j < lines.len()
            && lines[j].rect.1 - lines[i].rect.1 <= lines[j].height.min(lines[i].height) / 3
        {
            j += 1;
        }
        lines[i..j].sort_by_key(|l| l.rect.0);
        i = j;
    }
    // Require a real gutter between multi-line paragraphs on both sides.
    // A spanning heading/footer may sit outside the columns; a spanning
    // paragraph inside them is evidence against a single two-column layout.
    if lines.len() < 4 {
        return;
    }
    let left_edge = lines.iter().map(|l| l.rect.0).min().unwrap();
    let page_width = lines.iter().map(|l| l.rect.0 + l.rect.2).max().unwrap() - left_edge;
    let mut body: Vec<_> = lines
        .iter()
        .filter(|l| l.rect.3 > l.height * 2 && l.rect.2 * 5 < page_width * 4)
        .map(|l| l.rect)
        .collect();
    if body.len() < 2 {
        return;
    }
    body.sort_by_key(|r| r.0);
    let mut right = body[0].0 + body[0].2;
    let mut gap = 0;
    let mut mid = 0;
    for &(x, _, w, _) in &body[1..] {
        if x - right > gap {
            gap = x - right;
            mid = right + gap / 2;
        }
        right = right.max(x + w);
    }
    if gap < 10 {
        return;
    }
    let left = |r: &Area| r.0 + r.2 <= mid;
    let extent = |side: bool| {
        body.iter()
            .filter(|r| left(r) == side)
            .fold((i32::MAX, i32::MIN), |(top, bot), r| {
                (top.min(r.1), bot.max(r.1 + r.3))
            })
    };
    let (a, b) = extent(true);
    let (c, d) = extent(false);
    if a.max(c) >= b.min(d) {
        return;
    }
    let mut top = a.min(c);
    // A pair of short headings belongs with its own columns. A lone
    // page heading or a toolbar above the gutter stays in page order.
    let heading = |side: bool, first: i32| {
        let x = body
            .iter()
            .filter(|r| left(r) == side && r.1 == first)
            .map(|r| r.0)
            .min()?;
        lines
            .iter()
            .filter(|l| {
                let r = l.rect;
                left(&r) == side
                    && (r.0 - x).abs() <= l.height
                    && r.3 <= l.height * 2
                    && (0..=l.height).contains(&(first - r.1 - r.3))
            })
            .max_by_key(|l| l.rect.1)
    };
    if let (Some(h1), Some(h2)) = (heading(true, a), heading(false, c)) {
        if (h1.rect.1 - h2.rect.1).abs() <= h1.height.min(h2.height) / 2 {
            top = top.min(h1.rect.1.min(h2.rect.1));
        }
    }
    let bottom = b.max(d);
    if !lines
        .iter()
        .any(|l| l.rect.0 < mid && !left(&l.rect) && l.rect.1 < bottom && l.rect.1 + l.rect.3 > top)
    {
        lines.sort_by_key(|l| {
            let r = l.rect;
            if r.1 + r.3 <= top {
                0
            } else if r.1 >= bottom {
                3
            } else if left(&r) {
                1
            } else {
                2
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn english_filter_uses_installed_script_pack_and_keeps_standalone_fallback() {
        assert_eq!(
            recognition_model(1, |_| true),
            recognition_model(0, |_| true)
        );
        assert_eq!(recognition_model(1, |name| name == "eng"), "eng");
        assert_eq!(recognition_model(1, |name| name != "chi_sim"), "eng");
        assert_eq!(recognition_model(2, |_| true), "jpn");
        assert!(!translate::foreign("中文说明", 1));
        assert!(!translate::foreign("ログイン", 1));
        assert!(translate::foreign("Sign in", 1));
    }
    #[test]
    fn reading_order_keeps_headers_and_separates_uneven_columns() {
        let row = |s: &str, r: Area| Line {
            rect: r,
            text: s.into(),
            translated: String::new(),
            height: 18,
            color: 0,
            cell: None,
        };
        let mut lines = vec![
            row("footer", (0, 300, 1000, 28)),
            row("right1", (690, 70, 310, 65)),
            row("left1", (0, 71, 620, 65)),
            row("title", (0, 0, 1000, 40)),
            row("left2", (0, 164, 620, 65)),
            row("right2", (690, 164, 310, 65)),
        ];
        let order = |lines: &[Line]| {
            lines
                .iter()
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
                .join(" ")
        };
        reading_order(&mut lines);
        assert_eq!(order(&lines), "title left1 left2 right1 right2 footer");
        let mut pair = lines.clone();
        pair.push(row("left-heading", (0, 45, 210, 19)));
        pair.push(row("right-heading", (690, 44, 180, 19)));
        reading_order(&mut pair);
        assert_eq!(
            order(&pair),
            "title left-heading left1 left2 right-heading right1 right2 footer"
        );
        lines.push(row("middle", (0, 139, 1000, 20)));
        reading_order(&mut lines);
        assert_eq!(
            order(&lines),
            "title left1 right1 middle left2 right2 footer"
        );
        for l in &mut lines {
            l.rect.3 = 18;
        }
        reading_order(&mut lines);
        assert_eq!(
            order(&lines),
            "title left1 right1 middle left2 right2 footer"
        );
    }
    #[test]
    fn split_only_recognizable_spaced_buttons_with_matching_word_boxes() {
        let words = vec![
            ("Open".into(), (0, 5, 43, 21)),
            ("Settings".into(), (74, 4, 130, 20)),
        ];
        assert!(separate_buttons(&words));
        assert!(!separate_buttons(&[
            words[0].clone(),
            ("Settings".into(), (48, 4, 105, 20))
        ]));
        assert!(!separate_buttons(&[
            words[0].clone(),
            ("Folder".into(), (74, 4, 130, 20))
        ]));
        let mut read = vec![];
        mixed_words(
            vec![
                ("文本".into(), (1, 1, 30, 19)),
                ("Go".into(), (40, 3, 68, 21)),
                ("说明".into(), (80, 1, 110, 19)),
                ("V".into(), (120, 2, 130, 21)),
            ],
            |s, r| read.push((s, r)),
        );
        assert_eq!(read, vec![("Go".into(), (40, 3, 68, 21))]);
    }
    #[test]
    fn uniform_frame_checks_every_channel_of_every_pixel() {
        let mut f = Frame {
            area: (0, 0, 81, 19),
            data: [3, 4, 7, 255].repeat(81 * 19),
        };
        assert!(f.solid());
        for i in [0, 377, f.data.len() - 2] {
            f.data[i] ^= 1;
            assert!(!f.solid());
            f.data[i] ^= 1;
        }
    }
    #[test]
    fn mark_on_the_baseline_needs_two_more_clear_rows() {
        let mut f = Frame {
            area: (0, 0, 180, 40),
            data: vec![255; 180 * 40 * 4],
        };
        let r = (5, 5, 145, 20);
        let s = "Visit the city library";
        for y in 22..25 {
            for x in 152..155 {
                f.data[(y * 180 + x) * 4] = 0;
            }
        }
        assert!(f.period_candidate(r, s).is_some());
        f.data[(25 * 180 + 153) * 4] = 0;
        assert!(f.period_candidate(r, s).is_none());
    }
    #[test]
    fn high_dpi_period_probe_rejects_other_ink_and_clipped_edges() {
        let mut f = Frame {
            area: (0, 0, 1536, 90),
            data: vec![255; 1536 * 90 * 4],
        };
        let r = (18, 10, 1450, 54);
        let text = "Please leave this area clear";
        for y in 47..53 {
            for x in 1472..1478 {
                f.data[(y * 1536 + x) * 4..(y * 1536 + x) * 4 + 3].fill(0);
            }
        }
        assert_eq!(f.period_candidate(r, text), Some((18, 10, 1468, 54)));
        assert_eq!(f.period_candidate((78, 10, 1450, 54), text), None);
        f.data[(21 * 1536 + 1472) * 4] = 0;
        assert_eq!(f.period_candidate(r, text), None);
    }
    #[test]
    fn period_probe_requires_separated_baseline_ink_and_space() {
        let mut f = Frame {
            area: (0, 0, 140, 32),
            data: vec![255; 140 * 32 * 4],
        };
        let r = (10, 4, 100, 18);
        let text = "They went home early";
        assert_eq!(f.period_candidate(r, text), None);
        for y in 16..18 {
            for x in 112..114 {
                f.data[(y * 140 + x) * 4..(y * 140 + x) * 4 + 3].fill(0);
            }
        }
        assert_eq!(f.period_candidate(r, text), Some((10, 4, 106, 18)));
        assert_eq!(f.period_candidate(r, "They went home early."), None);
        assert_eq!(f.period_candidate(r, "GPU"), None);
        assert_eq!(f.period_candidate((40, 4, 100, 18), text), None);
        f.data[(7 * 140 + 113) * 4] = 0;
        assert_eq!(f.period_candidate(r, text), None);
    }
    #[test]
    fn block_layout_requires_aligned_rows_on_flat_paper() {
        let mut f = Frame {
            area: (0, 0, 240, 150),
            data: vec![255; 240 * 150 * 4],
        };
        assert!(plain_column(&f, false).is_none());
        for row in [14, 62, 105] {
            for y in row..row + 20 {
                for x in 12..120 {
                    if x % 5 != 0 {
                        f.data[(y * 240 + x) * 4..(y * 240 + x) * 4 + 3].fill(0);
                    }
                }
            }
            assert_eq!(plain_column(&f, true), Some(20));
            assert_eq!(plain_column(&f, false).is_some(), row != 14);
        }
        f.data[4 * (66 * 240 + 210)] = 0;
        assert!(plain_column(&f, true).is_none());
        f.data[4 * (66 * 240 + 210)] = 255;
        for y in 54..62 {
            f.data[(y * 240 + 30) * 4] = 0;
        }
        assert!(plain_column(&f, false).is_none());
    }
    #[test]
    fn separate_controls_are_not_a_single_korean_label() {
        let mut f = Frame {
            area: (0, 0, 124, 30),
            data: vec![255; 124 * 30 * 4],
        };
        for y in 8..20 {
            for x in (5..45).chain(78..119) {
                f.data[(y * 124 + x) * 4..(y * 124 + x) * 4 + 3].fill(0);
            }
        }
        assert!(!single_label(&f, (5, 4, 114, 20)));
        assert!(single_label(&f, (5, 4, 40, 20)));
    }
    #[test]
    fn korean_spacing_needs_visible_gaps_and_existing_breaks() {
        let mut f = Frame {
            area: (0, 0, 116, 24),
            data: vec![255; 116 * 24 * 4],
        };
        let mut row = Line {
            rect: (2, 2, 112, 20),
            height: 20,
            color: 0xffffff,
            cell: None,
            text: "가 나 다 라 마".into(),
            translated: String::new(),
        };
        for x in [2, 22, 48, 68, 94] {
            for y in 5..20 {
                f.data[(y * 116 + x) * 4..(y * 116 + x + 16) * 4].fill(0);
            }
        }
        f.hangul_spacing(&mut row);
        assert_eq!(row.text, "가나 다라 마");
        for text in ["가 나다 라 마", "변경 시 5 GB", "설 정 을 ABC"] {
            row.text = text.to_owned();
            f.hangul_spacing(&mut row);
            assert_eq!(row.text, text);
        }
    }
    #[test]
    fn japanese_spacing_keeps_latin_units_and_korean_word_boundaries() {
        for (s, want) in [
            ("設定 を 開い て くだ さい 。", "設定を開いてください。"),
            ("USB 接続 を 24 V に 設定", "USB 接続を 24 V に設定"),
            ("午後 4 時 に", "午後4時に"),
            ("4 ト", "4 ト"),
            ("ハ 7", "ハ 7"),
            ("설정을 열어 주세요.", "설정을 열어 주세요."),
            ("Open settings", "Open settings"),
        ] {
            let mut x = s.to_owned();
            join_japanese(&mut x);
            assert_eq!(x, want);
        }
        let mut pixels = vec![255; 48 * 56];
        for i in [16, 17, 28, 29] {
            pixels[48 * 22 + i] = 0;
        }
        let w = tighten_gaps(&mut pixels, 48, 24);
        assert_eq!(pixels.len(), w * 56);
        assert_eq!(pixels.iter().filter(|v| **v == 0).count(), 4);
        assert_eq!(enlarge(&pixels, w, 56, true).len(), (w * 3 / 2) * 56);
    }
    fn event_frame(ids: &[u8]) -> (Frame, Vec<Line>) {
        let mut f = Frame {
            area: (-100, 30, 160, 120),
            data: vec![0; 160 * 120 * 4],
        };
        let band = LogBand {
            top: 10,
            step: 20,
            count: ids.len() as i32,
            left: 30,
            right: 140,
        };
        let mut rows = vec![];
        for (i, &id) in ids.iter().enumerate() {
            let y = band.top + i as i32 * band.step;
            if id == 0 {
                continue;
            }
            f.data[((y + 4) * 160 + 50) as usize * 4] = id;
            rows.push(Line {
                rect: (40, y, 60, 18),
                text: format!("Event {id}"),
                translated: format!("事件 {id}"),
                color: 0,
                height: 15,
                cell: Some(Cell {
                    ink: 0xffffff,
                    log: Some(band),
                }),
            });
        }
        (f, rows)
    }
    #[test]
    fn rounding_the_grid_does_not_clear_verified_variants() {
        let (a, rows) = event_frame(&[1, 2, 3, 4]);
        let (b, mut alt) = event_frame(&[5, 6, 7, 8]);
        let mut history = LogHistory::default();
        history.remember(&a, &rows);
        for (n, l) in alt.iter_mut().enumerate() {
            let band = l.cell.as_mut().unwrap().log.as_mut().unwrap();
            band.left += 1;
            band.right += 2;
            band.step -= 1;
            band.top += 2;
            l.rect.1 = band.top + n as i32 * band.step;
        }
        history.remember(&b, &alt);
        let mut result = vec![rows[1].clone()];
        history.fill(&a, &mut result);
        result.sort_by_key(|l| l.rect.1);
        assert_eq!(result, rows);
    }
    #[test]
    fn log_history_requires_exact_glyphs_and_preserves_new_suffixes() {
        let (a, rows) = event_frame(&[1, 2, 3, 4]);
        let mut history = LogHistory::default();
        history.remember(&a, &rows);
        let (b, alternate) = event_frame(&[5, 6, 7, 8]);
        history.remember(&b, &alternate);
        let (mut next, expected) = event_frame(&[4, 5, 3, 1]);
        // Allow different vertical padding but reject one extra pixel at the end.
        next.data[(14 * 160 + 50) * 4] = 0;
        next.data[(15 * 160 + 50) * 4] = 4;
        next.data[(59 * 160 + 129) * 4] = 1;
        let mut found = vec![expected[1].clone()];
        history.fill(&next, &mut found);
        found.sort_by_key(|l| l.rect.1);
        assert_eq!(
            found,
            vec![
                expected[0].clone(),
                expected[1].clone(),
                expected[3].clone()
            ]
        );
        next.area.0 += 1;
        let mut moved = vec![expected[1].clone()];
        history.fill(&next, &mut moved);
        assert_eq!(moved.len(), 1);
    }
    #[test]
    fn repeated_messages_follow_local_scroll_without_reusing_unknown_or_empty_rows() {
        let (old, mut rows) = event_frame(&[1, 2, 1, 3, 1]);
        let (mut next, expected) = event_frame(&[2, 1, 3, 4, 0]);
        next.data[12 * 160 * 4..12 * 160 * 4 + 72].fill(128);
        let mut delayed = vec![];
        old.project_logs(&next, &rows, &mut delayed);
        old.track_hint(&next, &mut rows, 7);
        for mut placed in [delayed, rows] {
            placed.sort_by_key(|l| l.rect.1);
            assert_eq!(placed, expected[..3]);
        }
    }
    #[test]
    fn same_pixels_with_different_meanings_stay_in_their_slots() {
        let (frame, mut source) = event_frame(&[1, 2, 1, 3]);
        source[0].translated = "端口".into();
        source[2].translated = "港口".into();
        let mut out = Vec::new();
        frame.project_logs(&frame, &source, &mut out);
        assert_eq!(out, source);
        let mut history = LogHistory::default();
        history.remember(&frame, &source);
        let (next, rows) = event_frame(&[4, 1, 5, 3]);
        let mut retained = vec![rows[3].clone()];
        history.fill(&next, &mut retained);
        assert_eq!(retained, vec![rows[3].clone()]);
        frame.project_logs(&next, &source, &mut out);
        assert!(!out[4..].iter().any(|l| l.rect.1 == rows[1].rect.1));
    }
    #[test]
    fn unsampled_ink_and_capture_padding_differ() {
        let f = Frame {
            area: (0, 0, 192, 128),
            data: vec![255; 192 * 128 * 4],
        };
        let mut other = f.clone();
        for p in other.data.chunks_exact_mut(4) {
            p[3] = 0;
        }
        assert!(f.same_image(&other));
        assert!(f.same(&other, (0, 0, 192, 128)));
        for y in 8..23 {
            for x in [10, 22, 28, 37] {
                other.data[(y * 192 + x) * 4] = 0;
            }
        }
        assert_eq!(f.signature(), other.signature());
        assert!(!f.same_image(&other));
    }
    #[test]
    fn trailing_pixel_outside_sampled_hash_expires_the_whole_row() {
        let (f, rows) = event_frame(&[1, 2, 3, 4]);
        for y in [9, 13, 28] {
            let mut next = f.clone();
            next.data[(y * 160 + 121) * 4] = 255;
            assert_eq!(f.signature(), next.signature());
            assert!(f.same(&next, rows[0].rect));
            assert!(!f.matches_line(&next, &rows[0]));
            let mut result = vec![];
            f.project_logs(&next, &rows, &mut result);
            assert_eq!(result, rows[1..]);
        }
    }
    #[test]
    fn no_late_log_on_changed_window_or_new_suffix() {
        let (old, mut rows) = event_frame(&[1, 2, 3, 4]);
        let mut next = old.clone();
        next.area.2 = 140;
        let mut projected = vec![];
        old.project_logs(&next, &rows, &mut projected);
        assert!(projected.is_empty());
        next = old.clone();
        rows[0].cell.as_mut().unwrap().log = None;
        next.data[(11 * 160 + 101) * 4] = 99;
        assert!(!old.matches_line(&next, &rows[0]));
        old.track(&next, &mut rows);
        assert_eq!(rows.len(), 3);
    }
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
        mask_controls(&mut data, frame, (-203, 299, 9, 6));
        assert_eq!(data, [255; 48]);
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
            cell: None,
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
    fn changed_strips_only_shrink_with_full_width_gutters() {
        let mut frame = Frame {
            area: (0, 0, 40, 120),
            data: [7, 11, 19, 255].repeat(40 * 120),
        };
        let mut same = vec![true; 120];
        same[50..70].fill(false);
        assert_eq!(changed_bands(&frame, &same), [(40, 80)]);
        frame.data[(44 * 40 + 39) * 4] = 0;
        assert_eq!(changed_bands(&frame, &same), [(18, 80)]);
        frame.data[75 * 40 * 4] = 0;
        assert_eq!(changed_bands(&frame, &same), [(18, 102)]);
        same[77] = false;
        assert_eq!(changed_bands(&frame, &same), [(18, 102)]);
        same.fill(false);
        assert_eq!(changed_bands(&frame, &same), [(0, 120)]);
    }
    #[test]
    fn side_updates_require_blank_gutters_and_every_pixel_of_the_retained_panel() {
        let mut old = Frame {
            area: (12, 5, 768, 220),
            data: vec![255; 768 * 220 * 4],
        };
        let label = Line {
            rect: (8, 78, 127, 20),
            height: 20,
            text: "Home".into(),
            translated: String::new(),
            cell: None,
            color: 0,
        };
        old.data[(80 * 768 + 15) * 4] = 11;
        let mut next = old.clone();
        for y in 64..100 {
            next.data[(y * 768 + 648) * 4] = 0;
        }
        let rows = std::slice::from_ref(&label);
        let full = (0, 52, 768, 62);
        assert_eq!(
            changed_area(&next, &old, rows, 52, 114, 0),
            (384, 52, 384, 62)
        );
        assert_eq!(changed_area(&next, &old, rows, 52, 114, 4), full);
        let (kept, areas) = carry(&next, &old, rows).unwrap();
        assert_eq!(kept, rows);
        assert_eq!(areas[0].0, 384);
        next.data[(97 * 768 + 12) * 4] = 42;
        assert_eq!(changed_area(&next, &old, rows, 52, 114, 0), full);
        next = old.clone();
        next.data[(80 * 768 + 20) * 4] = 11;
        assert_eq!(
            changed_area(&next, &old, rows, 52, 114, 0),
            (0, 52, 384, 62)
        );
        for x in 140..660 {
            next.data[(100 * 768 + x) * 4] = 181;
        }
        assert_eq!(changed_area(&next, &old, rows, 52, 114, 0), full);
    }
    #[test]
    fn moving_scrollbar_requires_exact_thumb_geometry() {
        let mut f = Frame {
            area: (0, 0, 400, 300),
            data: vec![255; 400 * 300 * 4],
        };
        assert_eq!(scroll_thumb(&f), None);
        for y in 40..128 {
            for x in 391..396 {
                f.data[(y * 400 + x) * 4..(y * 400 + x) * 4 + 3].fill(130);
            }
        }
        let shape = scroll_thumb(&f);
        assert_eq!(shape, Some((7, 11, 88, [130; 3])));
        let mut moved = f.clone();
        moved.data.copy_within(0..200 * 400 * 4, 32 * 400 * 4);
        assert_eq!(scroll_thumb(&moved), shape);
        moved.data[(112 * 400 + 393) * 4] = 1;
        assert!(scroll_thumb(&moved).is_none());
        f.data[(150 * 400 + 391) * 4..(150 * 400 + 391) * 4 + 3].fill(130);
        assert!(scroll_thumb(&f).is_none());
    }
    #[test]
    fn sparse_edits_do_not_force_a_complete_rescan() {
        let old = Frame {
            area: (0, 0, 128, 1200),
            data: vec![245; 128 * 1200 * 4],
        };
        let mut next = Frame {
            area: old.area,
            data: old.data.clone(),
        };
        for y in [55, 365, 710, 1056] {
            next.data[(y * 128 + 51) * 4] = 0;
        }
        let (kept, dirty) = carry(&next, &old, &[]).unwrap();
        assert!(kept.is_empty());
        assert_eq!(dirty.len(), 4);
        for y in [55, 365, 710, 1056] {
            assert!(dirty
                .iter()
                .any(|&(x, t, w, h)| x <= 51 && 51 < x + w && t <= y && y < t + h));
        }
        for y in 0..1200 {
            if (y % 300) < 100 {
                next.data[(y * 128 + 51) * 4] = 0;
            }
        }
        assert!(carry(&next, &old, &[]).is_none());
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
            cell: None,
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
        assert!(bands[0].1 <= 300);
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
            cell: None,
            translated: String::new(),
        };
        let old = [make(40, 80, "Docs"), make(161, 90, "Examples")];
        let mut fresh = vec![make(40, 211, "Docs 00 Examples")];
        restore_stable(&frame, &frame, &old, &mut fresh);
        assert_eq!(fresh, old);
        let mut next = frame.clone();
        next.data[(31 * 500 + 250) * 4] = 230;
        let old = [make(40, 200, "Automatic retry mode")];
        let changed = make(40, 240, "Automatic retry mode off");
        let mut fresh = vec![changed.clone()];
        restore_stable(&frame, &next, &old, &mut fresh);
        assert_eq!(fresh, [changed]);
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
            cell: None,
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
            cell: None,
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
            cell: None,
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
    fn tall_picture_splits_only_in_verified_gutters() {
        let mut f = Frame {
            area: (0, 0, 1000, 1600),
            data: vec![255; 1000 * 1600 * 4],
        };
        for y in 0..1600 {
            if !(765..830).contains(&y) {
                f.data[4 * (y * 1000 + 170)] = 0;
            }
        }
        if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 8) {
            assert_eq!(picture_bands(&f), [(0, 800), (800, 1600)]);
        }
        for y in 765..830 {
            f.data[4 * (y * 1000 + 170)] = 0;
        }
        assert!(picture_bands(&f).len() < 2);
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
    #[test]
    fn log_history_ignores_row_above_first_slot() {
        let (f, rows) = event_frame(&[1, 2, 3, 4]);
        let mut history = LogHistory::default();
        history.remember(&f, &rows);
        let mut above = rows[0].clone();
        above.translated = "越界行".into();
        above.rect.1 = rows[0].rect.1 - 12;
        history.remember(&f, &[above]);
        let mut result = vec![rows[1].clone()];
        history.fill(&f, &mut result);
        assert!(result.iter().all(|l| l.translated != "越界行"));
    }
    #[test]
    fn mixed_polarity_normalizes_dark_and_light_panes_to_dark_on_light() {
        let w = 160;
        let h = 64;
        let mut gray = vec![240u8; w * h];
        for y in 0..h {
            for x in 0..w / 2 {
                gray[y * w + x] = 20;
            }
        }
        // Light text on dark left pane and dark text on light right pane.
        gray[16 * w + 20] = 235;
        gray[16 * w + 100] = 15;
        assert!(has_mixed_polarity(&gray, w, h));
        normalize_local_blocks(&mut gray, w, h, None);
        assert!(gray[16 * w + 10] > 230 && gray[16 * w + 90] > 230);
        assert!(gray[16 * w + 20] < 40 && gray[16 * w + 100] < 40);
        let uniform = vec![240u8; w * h];
        assert!(!has_mixed_polarity(&uniform, w, h));
    }
    #[test]
    fn flat_midtones_retain_light_and_dark_ink() {
        for (base, ink) in [(140u8, 255), (110, 0)] {
            let mut gray = vec![base; 40 * 32];
            gray[11] = ink;
            gray[12] += 5;
            normalize_local_blocks(&mut gray, 40, 32, None);
            assert!(gray[11] < 20);
            assert_eq!(gray[12], 255);
        }
    }
    #[test]
    fn status_and_heading_stay_separate_from_instructions() {
        let row = |y, h, t: &str| Line {
            rect: (10, y, 280, h),
            height: h,
            text: t.into(),
            translated: String::new(),
            cell: None,
            color: 0,
        };
        for (first, second, count) in [
            (
                row(10, 18, "Changes were saved"),
                row(36, 14, "Open the new file."),
                2,
            ),
            (
                row(10, 18, "2 hours remaining"),
                row(36, 18, "Leave it to cool."),
                2,
            ),
            (
                row(10, 18, "2 hours remaining"),
                row(36, 18, "to finish the job."),
                1,
            ),
            (
                row(10, 18, "The screen shows there are"),
                row(36, 18, "12 minutes remaining"),
                1,
            ),
            (
                row(10, 18, "The visitors arrived from"),
                row(36, 18, "New York yesterday."),
                1,
            ),
            (
                row(10, 18, "Give your plant two hours"),
                row(36, 14, "of sun every day."),
                1,
            ),
        ] {
            assert_eq!(paragraphs(vec![first, second]).len(), count);
        }
    }
    #[test]
    fn only_join_abbreviations_to_lowercase_continuations() {
        let row = |y, t: &str| Line {
            rect: (10, y, 260, 18),
            height: 18,
            text: t.into(),
            translated: String::new(),
            cell: None,
            color: 0,
        };
        let a = "Choose a color, e.g.";
        let p = paragraphs(vec![row(10, a), row(33, "blue or green.")]);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].text, "Choose a color, e.g. blue or green.");
        assert_eq!(
            paragraphs(vec![row(10, a), row(33, "Edit settings.")]).len(),
            2
        );
        assert_eq!(
            paragraphs(vec![row(10, "Choose a color."), row(33, "blue or green.")]).len(),
            2
        );
    }
    #[test]
    fn english_ocr_repairs_require_sentence_or_ui_context() {
        for (s, t) in [
            ("| can finish this today.", "I can finish this today."),
            (
                "| couldn't hear what he said.",
                "I couldn't hear what he said.",
            ),
            (
                "l haven't finished the report.",
                "I haven't finished the report.",
            ),
            (
                "lf you need help, contact us.",
                "If you need help, contact us.",
            ),
            (
                "l tried a different monitor.",
                "I tried a different monitor.",
            ),
            (
                "export APP_DIR=. /assets/ui.json",
                "export APP_DIR=./assets/ui.json",
            ),
            ("@sam - 12 minutes ago", "@sam · 12 minutes ago"),
            ("r/demo ・2 hours ago", "r/demo · 2 hours ago"),
            ("u/example . 1 day ago", "u/example · 1 day ago"),
        ] {
            let mut text = s.to_owned();
            clean_english_ocr(&mut text);
            assert_eq!(text, t);
        }
        for s in [
            "| Open recent files",
            "lf file.txt",
            "l = 1 + 2",
            "l on the left",
            "Limit -2 hours ago",
            "export DIR=. /a b",
            "export FOO=./data/frag.]son",
        ] {
            let mut text = s.to_owned();
            clean_english_ocr(&mut text);
            assert_eq!(text, s);
        }
    }
    #[test]
    fn panel_edges_cannot_cover_multiple_controls() {
        assert!(panel_border("ee", 3840, 14));
        assert!(panel_border("LJE | CJL", 1250, 109));
        assert!(!panel_border("I/O", 48, 16));
        assert!(!panel_border("Manage storage devices", 339, 22));
        assert!(!panel_border("Open    Settings    Help", 360, 18));
    }
    #[test]
    fn a_small_isoluminant_label_is_not_lost_in_a_neutral_page() {
        let (w, h) = (320, 160);
        let mut pixels = vec![255; w * h * 4];
        let mut gray = vec![255; w * h];
        for y in 60..90 {
            for x in 80..152 {
                let i = y * w + x;
                pixels[i * 4..i * 4 + 3].copy_from_slice(if x % 8 < 4 {
                    &[39, 68, 217]
                } else {
                    &[1, 172, 35]
                });
                gray[i] = 110;
            }
        }
        assert!(color_edges(&gray, &pixels, w));
        assert!(!color_edges(&gray, &vec![255; pixels.len()], w));
        assert!(!color_edges(&[22; 3], &[22; 12], 3));
    }
    #[test]
    fn color_keeps_equal_brightness_strokes_in_a_partial_edge_block() {
        let (w, h) = (53, 35);
        // RGB (217,68,39) and (35,172,1) differ by only one gray level.
        let mut bgra = [39, 68, 217, 255].repeat(w * h);
        let mut gray = vec![145; w * h];
        let i = 33 * w + 50;
        bgra[i * 4..i * 4 + 4].copy_from_slice(&[1, 172, 35, 255]);
        gray[i] = 144;
        normalize_local_blocks(&mut gray, w, h, Some(&bgra));
        assert!(gray[i] < 10);
        assert_eq!(gray[i - 1], 255);
    }
    #[test]
    fn color_gradient_can_have_ink_at_the_median_luminance() {
        let mut gray = Vec::new();
        let mut pixels = Vec::new();
        for _ in 0..32 {
            for x in 0..40 {
                let (color, luma) = match x {
                    0..18 => ([40, 69, 218, 255], 144),
                    18..24 => ([1, 170, 35, 255], 145),
                    _ => ([38, 67, 216, 255], 146),
                };
                pixels.extend(color);
                gray.push(luma);
            }
        }
        normalize_local_blocks(&mut gray, 40, 32, Some(&pixels));
        assert!(gray[19] < 10);
        assert_eq!((gray[0], gray[30]), (255, 255));
    }
    #[test]
    fn textured_blocks_keep_the_directional_filter() {
        let mut gray = [80, 160].repeat(20 * 32);
        gray[1] = 255;
        normalize_local_blocks(&mut gray, 40, 32, None);
        assert_eq!(gray[0], 98);
        assert_eq!(gray[1], 255);
    }
    #[test]
    fn wide_strips_keep_small_glyphs_and_map_edges_outwards() {
        let strip = ocr_scale(3201, 136);
        assert_eq!(strip, (3, 2));
        assert_eq!(
            ocr_rect((4781, 183, 4801, 204), 3201, 136, strip),
            (3187, 122, 14, 14)
        );
        assert_eq!(ocr_scale(3840, 400), (1, 1));
        let desktop = ocr_scale(3840, 2160);
        assert_eq!(desktop, (2, 3));
        assert_eq!(
            ocr_rect((1, 3, 17, 13), 3840, 2160, desktop),
            (1, 4, 25, 16)
        );
    }
}
