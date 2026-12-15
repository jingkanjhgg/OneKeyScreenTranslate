use crate::{
    config::Config,
    vision::{Area, Frame, Line},
    wide, Result,
};
use std::mem::zeroed;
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
// Use the exact same bounds to render a label and to ignore its pixels in a
// change probe. Small translations may extend past the original text box.
pub fn label_layout(line: &Line) -> (Area, i32) {
    let (x, y, w, h) = line.rect;
    let mut size = (line.height * 9 / 10 + 2).clamp(11, 55);
    let rh = h.max(size + 2);
    let mut rw = w + 4;
    let n = line
        .translated
        .chars()
        .map(|c| if c.is_ascii() { 0.58 } else { 1.0 })
        .sum::<f32>();
    if h < line.height * 2 {
        while size > 11 && n * size as f32 > rw as f32 {
            size -= 1;
        }
        if n * size as f32 > rw as f32 {
            rw += 8;
        }
    } else {
        while size > 11 && (n * size as f32 * size as f32 * 1.3) > (rw * rh) as f32 {
            size -= 1;
        }
    }
    ((x - 2, y - (rh - h) / 2 - 1, rw + 3, rh + 2), size)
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
        }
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
            let f = font(self.n(size), bold);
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
            DeleteObject(f);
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
            let fg = if ((c >> 16) * 3 + ((c >> 8) & 255) * 6 + (c & 255)) > 1390 {
                0x181c1d
            } else {
                0xfafafa
            };
            let (box_rect, size) = label_layout(line);
            let (x, y, w, h) = box_rect;
            self.fill(box_rect, bg);
            if line.rect.3 >= line.height * 2 {
                self.write(
                    (x + 1, y + 1, w - 4, h - 1),
                    &line.translated,
                    size,
                    fg,
                    false,
                    DT_WORDBREAK | DT_END_ELLIPSIS,
                )
            } else {
                self.text(
                    (x + 1, y + 1, w - 4, h - 2),
                    &line.translated,
                    size,
                    fg,
                    false,
                    false,
                )
            }
        }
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
            self.text((82, 38, 132, 42), "一键屏译", 21, 0x203954, true, false);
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
