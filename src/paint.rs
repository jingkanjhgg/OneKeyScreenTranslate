use crate::{
    config::Config,
    vision::{Area, Frame, Line},
    wide, Result,
};
use std::{cell::RefCell, collections::HashMap, mem::zeroed};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*};
const INK: u32 = 0x23282c;
const GRAY: u32 = 0x54616a;
const WHITE: u32 = 0xffffff;
const LIME: u32 = 0xd6ed8d;
const PANEL: u32 = 0xeef0f1;
const GREEN: u32 = 0x53721d;
pub const CLEAR: u32 = 0xff00ff;
pub fn rgb(c: u32) -> u32 {
    (c & 0xff00) | ((c & 255) << 16) | ((c >> 16) & 255)
}
pub fn rect((x, y, w, h): Area) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
pub fn inside(r: Area, x: i32, y: i32) -> bool {
    x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
}
// The source height sets the preferred font. GDI checks the actual translation below.
fn label_layout(line: &Line, min_font: i32, max_font: i32) -> (Area, i32) {
    let (x, y, w, h) = line.rect;
    let lo = min_font.max(10);
    let hi = max_font.max(lo);
    if line.cell.is_some() {
        return ((x - 1, y - 1, w + 2, h + 2), line.height.clamp(lo, hi));
    }
    let size = (line.height * 9 / 10 + 1).clamp(lo, hi);
    let pad = 1 + ((size + 3 - h).max(0) / 2).min(h / 2);
    ((x - 2, y - pad, w + 4, h + 2 * pad), size)
}

// Only share the gap between disjoint source boxes. Never borrow part of
// the next column or row, even if translated results arrive out of order.
fn limit_padding(bounds: Area, (x, y, w, h): Area, lines: &[Line]) -> Area {
    let mut r = rect(bounds);
    for other in lines {
        let (a, b, c, d) = other.rect;
        if a + c <= x || a >= x + w {
            if b < bounds.1 + bounds.3 && b + d > bounds.1 {
                if a >= x + w {
                    r.right = r.right.min((a + x + w) / 2);
                } else {
                    r.left = r.left.max((a + c + x) / 2);
                }
            }
        } else if b >= y + h {
            r.bottom = r.bottom.min((b + y + h) / 2);
        } else if b + d <= y {
            r.top = r.top.max((b + d + y) / 2);
        }
    }
    (r.left, r.top, r.right - r.left, r.bottom - r.top)
}

fn luminance(c: u32) -> f32 {
    static LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            let v = i as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let channel = |shift: u32| LINEAR[((c >> shift) & 255) as usize];
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

fn label_ink(bg: u32, sampled: Option<u32>) -> u32 {
    let b = luminance(bg);
    let dark = b > 0.18;
    let mut fg = sampled.unwrap_or(if dark { 0x181c1d } else { 0xfafafa });
    if fg == CLEAR {
        fg = 0xfe00fe;
    }
    // Retain distinct terminal status colors. If necessary, tint them toward
    // the higher-contrast endpoint, keeping the transparent color key unused.
    for _ in 0..4 {
        let f = luminance(fg);
        if f.max(b) + 0.05 >= 4.5 * (f.min(b) + 0.05) {
            return fg;
        }
        fg = ((fg & 0xfefefe) >> 1) + if dark { 0 } else { 0x808080 };
    }
    if dark {
        0
    } else {
        WHITE
    }
}
thread_local! {
    static FONT_CACHE: RefCell<HashMap<(i32, bool), isize>> = RefCell::new(HashMap::new());
}
// Borrow a cached GDI font handle for the duration of a single draw call.
// Callers always restore the DC's prior font before returning, so eviction
// never deletes an active font.
unsafe fn with_cached_font<R>(height: i32, bold: bool, f: impl FnOnce(HFONT) -> R) -> R {
    let key = (height.max(1), bold);
    let handle = FONT_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(&h) = map.get(&key) {
            return h as HFONT;
        }
        if map.len() >= 128 {
            for (_, old) in map.drain() {
                DeleteObject(old as HGDIOBJ);
            }
        }
        let created = font(key.0, key.1);
        if !created.is_null() {
            map.insert(key, created as isize);
        }
        created
    });
    f(handle)
}
pub unsafe fn font(height: i32, bold: bool) -> HFONT {
    CreateFontW(
        -height,
        0,
        0,
        0,
        if bold { 700 } else { 400 },
        0,
        0,
        0,
        DEFAULT_CHARSET as _,
        0,
        0,
        CLEARTYPE_QUALITY as _,
        0,
        wide("Microsoft YaHei UI").as_ptr(),
    )
}
pub struct Canvas {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pub w: i32,
    pub h: i32,
    pub scale: f32,
    min_font: i32,
    max_font: i32,
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}
impl Canvas {
    pub unsafe fn new(base: HDC, w: i32, h: i32, scale: f32) -> Self {
        let dc = CreateCompatibleDC(base);
        let bitmap = CreateCompatibleBitmap(base, w, h);
        let old = SelectObject(dc, bitmap);
        SetBkMode(dc, TRANSPARENT as i32);
        Self {
            dc,
            bitmap,
            old,
            w,
            h,
            scale,
            min_font: 11,
            max_font: 55,
        }
    }
    pub unsafe fn reuse(
        slot: &mut Option<Self>,
        base: HDC,
        w: i32,
        h: i32,
        scale: f32,
    ) -> &mut Self {
        let needs_new = slot
            .as_ref()
            .is_none_or(|c| c.w != w || c.h != h || (c.scale - scale).abs() > f32::EPSILON);
        if needs_new {
            *slot = Some(Self::new(base, w, h, scale));
        }
        slot.as_mut().unwrap()
    }
    pub fn set_dpi(&mut self, dpi: f32) {
        let dpi = dpi.clamp(1.0, 3.0);
        self.min_font = (11.0 * dpi).round().clamp(11.0, 24.0) as i32;
        self.max_font = (55.0 * dpi).round().clamp(55.0, 120.0) as i32;
    }
    pub fn n(&self, i: i32) -> i32 {
        (i as f32 * self.scale).round() as i32
    }
    fn area(&self, (x, y, w, h): Area) -> Area {
        (self.n(x), self.n(y), self.n(w), self.n(h))
    }
    pub fn fill(&self, r: Area, c: u32) {
        unsafe {
            let brush = CreateSolidBrush(rgb(c));
            FillRect(self.dc, &rect(self.area(r)), brush);
            DeleteObject(brush);
        }
    }
    pub fn round(&self, r: Area, radius: i32, c: u32, border: u32) {
        unsafe {
            let (x, y, w, h) = self.area(r);
            let d = self.n(radius * 2);
            let b = CreateSolidBrush(rgb(c));
            let p = CreatePen(PS_SOLID, 1, rgb(border));
            let ob = SelectObject(self.dc, b);
            let op = SelectObject(self.dc, p);
            RoundRect(self.dc, x, y, x + w, y + h, d, d);
            SelectObject(self.dc, ob);
            SelectObject(self.dc, op);
            DeleteObject(b);
            DeleteObject(p);
        }
    }
    pub fn text(&self, r: Area, s: &str, size: i32, c: u32, bold: bool, center: bool) {
        self.write(
            r,
            s,
            size,
            c,
            bold,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | if center { DT_CENTER } else { DT_LEFT },
        );
    }
    fn write(&self, r: Area, s: &str, size: i32, c: u32, bold: bool, flags: u32) {
        unsafe {
            with_cached_font(self.n(size), bold, |f| {
                let old = SelectObject(self.dc, f);
                SetTextColor(self.dc, rgb(c));
                DrawTextW(
                    self.dc,
                    wide(s).as_ptr(),
                    -1,
                    &mut rect(self.area(r)),
                    flags | DT_NOPREFIX,
                );
                SelectObject(self.dc, old);
            });
        }
    }
    fn line(&self, points: &[(i32, i32)], width: i32, c: u32) {
        unsafe {
            let pen = CreatePen(PS_SOLID, self.n(width), rgb(c));
            let old = SelectObject(self.dc, pen);
            let pts = points
                .iter()
                .map(|(x, y)| POINT {
                    x: self.n(*x),
                    y: self.n(*y),
                })
                .collect::<Vec<_>>();
            Polyline(self.dc, pts.as_ptr(), pts.len() as i32);
            SelectObject(self.dc, old);
            DeleteObject(pen);
        }
    }
    pub fn draw_image(&self, frame: &Frame) {
        unsafe {
            let (_, _, w, h) = frame.area;
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            SetDIBitsToDevice(
                self.dc,
                0,
                0,
                w as _,
                h as _,
                0,
                0,
                0,
                h as _,
                frame.data.as_ptr().cast(),
                &bi,
                DIB_RGB_COLORS,
            );
        }
    }
    pub fn overlay(&self, lines: &[Line]) {
        self.fill((0, 0, self.w, self.h), CLEAR);
        self.labels(lines);
    }
    pub fn labels(&self, lines: &[Line]) {
        for line in lines {
            let c = rgb(line.color);
            let bg = if c == CLEAR { 0xfe00fe } else { c };
            let fg = label_ink(bg, line.cell.map(|cell| rgb(cell.ink)));
            let (bounds, size) = label_layout(line, self.min_font, self.max_font);
            let bounds = limit_padding(bounds, line.rect, lines);
            let mut r = rect(self.area(bounds));
            if line.cell.is_none() {
                r.left = r.left.max(self.n(line.rect.0 - 1));
            }
            r.left = r.left.max(0);
            r.top = r.top.max(0);
            r.right = r.right.min(self.w);
            r.bottom = r.bottom.min(self.h);
            if r.right <= r.left || r.bottom <= r.top {
                continue;
            }
            self.fill(bounds, bg);
            let bold = line.cell.is_some();
            let wrap = !bold && line.rect.3 >= line.height * 2;
            let flags = DT_NOPREFIX | if wrap { DT_WORDBREAK } else { DT_SINGLELINE };
            let text = wide(&line.translated);
            let px = self.label_size(&text, &r, self.n(size), bold, flags);
            unsafe {
                with_cached_font(px, bold, |face| {
                    let old = SelectObject(self.dc, face);
                    SetTextColor(self.dc, rgb(fg));
                    DrawTextW(
                        self.dc,
                        text.as_ptr(),
                        -1,
                        &mut r,
                        flags | DT_END_ELLIPSIS | if wrap { 0 } else { DT_VCENTER },
                    );
                    SelectObject(self.dc, old);
                });
            }
        }
    }

    // Measure the complete text before applying centering and ellipsis. This
    // also accounts for word breaks, font fallback and the font's line spacing.
    fn label_size(&self, text: &[u16], r: &RECT, preferred: i32, bold: bool, flags: u32) -> i32 {
        let fits = |px| unsafe {
            with_cached_font(px, bold, |face| {
                let old = SelectObject(self.dc, face);
                let mut m = *r;
                let height = DrawTextW(self.dc, text.as_ptr(), -1, &mut m, flags | DT_CALCRECT);
                SelectObject(self.dc, old);
                height > 0 && height <= r.bottom - r.top && m.right - m.left <= r.right - r.left
            })
        };
        if fits(preferred) {
            return preferred;
        }
        // Only relax the DPI preference when the translation would be cut off.
        // Keep a larger floor for prose than for tightly bounded terminal cells.
        let mut lo = if bold { 10 } else { 11 };
        let mut hi = preferred - 1;
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }
    pub fn home(
        &self,
        config: &Config,
        live: bool,
        status: &str,
        hot: usize,
    ) -> Vec<(usize, Area)> {
        let w = (self.w as f32 / self.scale) as i32;
        let h = (self.h as f32 / self.scale) as i32;
        let compact = w < 725;
        let mut buttons = vec![];
        self.fill((0, 0, w + 2, h + 2), 0xdfe1e3);
        let x = if compact { 10 } else { 231 };
        let m = if compact { 10 } else { 16 };
        let width = w - x - m;
        let half = x + width / 2;
        if !compact {
            self.round((16, 16, 203, h - 32), 22, 0xeaecee, 0xfafafa);
            self.round((30, 38, 42, 42), 12, INK, INK);
            self.line(
                &[(40, 55), (51, 49), (62, 55), (51, 61), (40, 55)],
                2,
                WHITE,
            );
            for y in [60, 65] {
                self.line(&[(40, y), (51, y + 6), (62, y)], 2, WHITE)
            }
            self.text(
                (82, 38, 132, 42),
                crate::APP_NAME,
                21,
                0x203954,
                true,
                false,
            );
            self.text(
                (173, 41, 43, 40),
                concat!("V", env!("CARGO_PKG_VERSION")),
                11,
                GRAY,
                false,
                false,
            );
            self.text((36, 105, 140, 24), "翻译", 14, GRAY, false, false);
            for (i, (name, icon)) in [
                ("翻译网页", "▤"),
                ("只翻一块", "⌗"),
                ("只翻一个窗口", "▣"),
                ("输入文字", "T"),
                ("设置", "⚙"),
            ]
            .iter()
            .enumerate()
            {
                let top = if i == 4 { h - 81 } else { 132 + 53 * i as i32 };
                let r = (28, top, if i == 4 { 94 } else { 179 }, 46);
                if i == 0 || hot == i + 1 {
                    self.round(r, 10, WHITE, 0xe2e5e6);
                }
                if i == 0 {
                    self.round((28, top + 4, 4, 38), 2, 0x94ac42, 0x94ac42)
                }
                if i == 4 {
                    self.fill((33, top - 9, 163, 1), 0xd5d9da);
                    if top >= 400 {
                        self.text(
                            (28, top - 47, 179, 31),
                            "点 × 可在后台运行",
                            14,
                            GRAY,
                            false,
                            true,
                        );
                    }
                    let exit = (128, top, 79, 46);
                    if hot == 13 {
                        self.round(exit, 10, WHITE, 0xe2e5e6);
                    }
                    self.text(exit, "退出", 16, GRAY, false, true);
                    buttons.push((13, self.area(exit)));
                }
                self.text(
                    (34, top, 35, 46),
                    icon,
                    22,
                    if i == 0 { GREEN } else { GRAY },
                    false,
                    true,
                );
                self.text((74, top, r.2 - 46, 46), name, 16, INK, i == 0, false);
                buttons.push((i + 1, self.area(r)));
            }
        }
        self.round((x, m, width, h - m * 2), 22, PANEL, 0xffffff);
        let show_model = width >= 560;
        let tools = if compact { 88 } else { 0 } + if show_model { 134 } else { 0 };
        self.text(
            (x + 22, m + 13, width - tools - 188, 55),
            "看外文网页",
            if width - tools < 385 {
                22
            } else if compact {
                26
            } else {
                33
            },
            INK,
            true,
            false,
        );
        let right = x + width - 24;
        if compact {
            let r = (right - 76, m + 15, 76, 43);
            self.round(r, 16, WHITE, 0xd3d9dd);
            self.text(r, "更多", 16, INK, false, true);
            buttons.push((7, self.area(r)))
        }
        let toggle = (right - tools - 136, m + 17, 136, 39);
        let enabled = config.remote_view;
        self.round(
            toggle,
            17,
            if hot == 17 { 0xe4efbd } else { WHITE },
            0xcdd3d4,
        );
        let (tx, ty, _, _) = toggle;
        self.round(
            (tx + 11, ty + 10, 35, 19),
            10,
            if enabled { GREEN } else { 0x899398 },
            if enabled { GREEN } else { 0x899398 },
        );
        self.round(
            (tx + if enabled { 29 } else { 14 }, ty + 13, 13, 13),
            7,
            WHITE,
            WHITE,
        );
        self.text((tx + 52, ty, 74, 39), "远程显示", 15, INK, true, true);
        buttons.push((17, self.area(toggle)));
        if show_model {
            let r = (right - 120 - if compact { 88 } else { 0 }, m + 17, 120, 39);
            self.round(r, 17, 0xf3f7e9, 0xd6dfbe);
            self.text(
                r,
                if config.local() {
                    "●  本机翻译"
                } else {
                    "●  联网翻译"
                },
                15,
                0x435325,
                true,
                true,
            );
        }
        let l = x + 19;
        let ww = width - 38;
        let top = m + 78;
        let y = h - m - 128;
        let bh = y - top - 14;
        self.round((l, top, ww, bh), 18, 0xfdfefe, 0xd8dcde);
        let example = bh >= 305 && ww > 435;
        let center = top + bh / 2 + if example { 55 } else { 5 };
        if example {
            let bw = ((ww - 108) / 2).min(325);
            let yy = center - 165;
            for (i, msg) in ["Welcome back!", "欢迎回来！"].iter().enumerate() {
                let xx = if i == 0 { half - bw - 31 } else { half + 31 };
                self.round((xx, yy, bw, 85), 12, 0xf6f7f8, 0xdfe3e5);
                for off in [15, 24, 33] {
                    self.round((xx + off, yy + 12, 4, 4), 2, 0xaeb5b8, 0xaeb5b8);
                }
                if i == 1 {
                    self.round((xx + 13, yy + 27, bw - 26, 40), 7, 0xe4efbd, 0xe4efbd)
                }
                self.text(
                    (xx + 4, yy + 23, bw - 8, 47),
                    msg,
                    if bw < 190 { 17 } else { 21 },
                    INK,
                    true,
                    true,
                );
            }
            self.line(
                &[
                    (half - 13, yy + 43),
                    (half + 13, yy + 43),
                    (half + 5, yy + 35),
                ],
                2,
                GREEN,
            );
            self.line(&[(half + 13, yy + 43), (half + 5, yy + 51)], 2, GREEN);
        }
        let prompt = if live {
            "正在翻译，点下面的按钮可以停止。"
        } else if config.local() {
            "先打开外文网页，再点下面的按钮。"
        } else {
            "联网时，屏幕文字会发给翻译服务。"
        };
        self.text(
            (l + 8, center - 73, ww - 16, 37),
            prompt,
            if ww < 410 { 15 } else { 17 },
            INK,
            false,
            true,
        );
        let bw = (ww - 42).min(420);
        let r = (half - bw / 2, center - 27, bw, 60);
        buttons.push((6, self.area(r)));
        self.round(r, 30, if hot == 6 { 0x3d4649 } else { 0x242729 }, 0x242729);
        self.text(
            (half - 44, center - 26, 108, 58),
            if live { "停止翻译" } else { "开始翻译" },
            22,
            WHITE,
            true,
            true,
        );
        if live {
            self.round((half - 62, center - 6, 17, 17), 2, LIME, LIME)
        } else {
            for i in 0..15 {
                let z = (15 - i) * 2 / 3;
                self.fill((half - 62 + i, center + 3 - z, 1, 2 * z + 1), LIME);
            }
        }
        self.text(
            (l + 10, center + 38, ww - 20, 34),
            status,
            15,
            GRAY,
            false,
            true,
        );
        self.round((l, y, ww, 108), 17, WHITE, 0xd8dcde);
        let shortcut = format!("开始或停止　{}", crate::hotkeys::label(&config.keys[0]));
        let tip = if config.remote_view {
            "远程桌面和录屏可看到译文。"
        } else {
            "用远程桌面时，请开启「远程显示」。"
        };
        for (i, msg) in [tip, &shortcut].iter().enumerate() {
            let yy = y + 18 + 42 * i as i32;
            self.round((l + 18, yy, 30, 30), 15, 0xedf3de, 0xedf3de);
            self.text(
                (l + 18, yy, 30, 30),
                &(i + 1).to_string(),
                16,
                GREEN,
                true,
                true,
            );
            self.text(
                (l + 58, yy, ww - if i == 1 { 173 } else { 64 }, 30),
                msg,
                if ww < 410 { 14 } else { 17 },
                INK,
                false,
                false,
            );
        }
        let keys = (l + ww - 116, y + 56, 101, 39);
        self.round(
            keys,
            13,
            if hot == 15 { 0xe4efbd } else { 0xf3f6e8 },
            0xd4dfb7,
        );
        self.text(keys, "改快捷键", 16, 0x435325, true, true);
        buttons.push((15, self.area(keys)));
        buttons
    }
    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        unsafe {
            let mut buf = vec![0u8; (self.w * self.h * 4) as usize];
            let mut b: BITMAPINFO = zeroed();
            b.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            b.bmiHeader.biWidth = self.w;
            b.bmiHeader.biHeight = -self.h;
            b.bmiHeader.biPlanes = 1;
            b.bmiHeader.biBitCount = 32;
            let old = SelectObject(self.dc, self.old);
            let ok = GetDIBits(
                self.dc,
                self.bitmap,
                0,
                self.h as _,
                buf.as_mut_ptr().cast(),
                &mut b,
                DIB_RGB_COLORS,
            );
            SelectObject(self.dc, old);
            if ok == 0 {
                return Err("画面读取失败".into());
            }
            for p in buf.chunks_exact_mut(4) {
                p.swap(0, 2);
                p[3] = 255;
            }
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|e| e.to_string())?;
            let mut enc = png::Encoder::new(file, self.w as u32, self.h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.write_header()
                .map_err(|e| e.to_string())?
                .write_image_data(&buf)
                .map_err(|e| e.to_string())?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_keep_readable_status_colors_and_avoid_the_transparent_key() {
        assert_eq!(label_ink(0x181c1d, Some(0x6fdf80)), 0x6fdf80);
        for bg in [0x00dd00, 0x00bece, 0x808080, 0xfe00fe, WHITE, 0] {
            for ink in [None, Some(CLEAR), Some(0x555555), Some(bg)] {
                let fg = label_ink(bg, ink);
                assert_ne!(fg, CLEAR);
                let (a, b) = (luminance(fg), luminance(bg));
                assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
            }
        }
    }

    #[test]
    fn padding_does_not_erase_adjacent_rows_or_columns() {
        let line = |rect| Line {
            rect,
            text: "Save".into(),
            translated: "保存设置".into(),
            cell: None,
            color: 0xffffff,
            height: 14,
        };
        let grid = [
            line((60, 10, 50, 14)),
            line((10, 24, 50, 14)),
            line((10, 10, 50, 14)),
        ];
        for dpi in [11, 17, 22] {
            let bounds = |l: &Line| {
                let (r, _) = label_layout(l, dpi, 110);
                rect(limit_padding(r, l.rect, &grid))
            };
            let corner = bounds(&grid[2]);
            assert_eq!(corner.right, bounds(&grid[0]).left);
            assert_eq!(corner.bottom, bounds(&grid[1]).top);
        }
    }

    #[test]
    fn gdi_fits_mixed_text_wrapped_paragraphs_and_dense_cells() {
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            assert!(!dc.is_null());
            let mut canvas = Canvas::new(dc, 200, 90, 1.);
            ReleaseDC(std::ptr::null_mut(), dc);
            for (text, w, h, preferred, bold, format, dpi) in [
                ("WWW 服务", 76, 21, 18, false, DT_SINGLELINE, 1.0),
                (
                    "请及时完成注册，以后可以修改设置。",
                    123,
                    38,
                    17,
                    false,
                    DT_WORDBREAK,
                    1.0,
                ),
                ("保存设置", 52, 16, 17, true, DT_SINGLELINE, 1.5),
                ("WWW 服务", 73, 19, 22, false, DT_SINGLELINE, 2.0),
                (
                    "请及时完成注册，以后可以修改设置。",
                    120,
                    36,
                    22,
                    false,
                    DT_WORDBREAK,
                    2.0,
                ),
                ("全屏", 150, 50, 22, false, DT_SINGLELINE, 2.0),
            ] {
                canvas.set_dpi(dpi);
                let s = wide(text);
                let flags = format | DT_NOPREFIX;
                let mut r = rect((10, 10, w, h));
                let size = canvas.label_size(&s, &r, preferred, bold, flags);
                assert!((10..=preferred).contains(&size));
                if w == 150 {
                    assert_eq!(size, preferred);
                }
                with_cached_font(size, bold, |font| {
                    let old = SelectObject(canvas.dc, font);
                    DrawTextW(canvas.dc, s.as_ptr(), -1, &mut r, flags | DT_CALCRECT);
                    SelectObject(canvas.dc, old);
                });
                assert!(
                    r.right - r.left <= w && r.bottom - r.top <= h,
                    "{text}, {size}px"
                );
            }
            let cell = Line {
                rect: (10, 10, 50, 14),
                text: "Save".into(),
                translated: "保存设置".into(),
                cell: Some(crate::vision::Cell {
                    ink: CLEAR,
                    log: None,
                }),
                color: 0,
                height: 14,
            };
            canvas.overlay(&[cell]);
            assert_eq!(GetPixel(canvas.dc, 8, 16), CLEAR);
            assert_eq!(GetPixel(canvas.dc, 61, 16), CLEAR);
            let mut ink = false;
            for y in 9..25 {
                for x in 9..61 {
                    let px = GetPixel(canvas.dc, x, y);
                    assert_ne!(px, CLEAR);
                    ink |= px != 0;
                }
            }
            assert!(ink);
        }
    }

    #[test]
    fn label_layout_scales_minimum_and_maximum_font_for_dpi() {
        let small = Line {
            rect: (10, 10, 60, 14),
            text: "Very long phrase".into(),
            translated: "这是一段非常长需要缩小的中文译文".into(),
            cell: None,
            color: 0xffffff,
            height: 12,
        };
        assert_eq!(label_layout(&small, 11, 55).1, 11);
        assert_eq!(label_layout(&small, 17, 83).1, 17);
        let huge = Line {
            rect: (10, 10, 1600, 120),
            text: "Title".into(),
            translated: "标题".into(),
            cell: None,
            color: 0xffffff,
            height: 96,
        };
        assert_eq!(label_layout(&huge, 11, 55).1, 55);
        assert_eq!(label_layout(&huge, 17, 83).1, 83);
    }
}
