use crate::{
    config::{Config, Profile, DEFAULT, NAMES},
    paint::{self, inside, Canvas},
    pipeline::{Message, Task, Work, Worker},
    vision::{Area, Frame, Line},
    wide, Result,
};
use std::{
    cell::Cell,
    cell::RefCell,
    mem::zeroed,
    ops::Range,
    path::Path,
    ptr::{null, null_mut},
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, Threading::*},
    UI::{
        Controls::{
            EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LINEFROMCHAR, EM_LINEINDEX, EM_LINESCROLL,
            EM_SETSEL,
        },
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};
const CLASS: &str = "OneKeyScreenTranslateRust";
const REMOTE_HINT: &str = "开始后，控制条在屏幕底部中央。";
const TRAY: u32 = WM_APP + 10;
const WAKE: u32 = WM_APP + 11;
const TRANSLATION_READY: u32 = WM_APP + 12;
const STANDBY: usize = 2;
const PREPARE_MANUAL: usize = 3;

fn prepare_during_edit(cfg: &Config, length: i32) -> bool {
    let minimum = if cfg.lang == 2 { 8 } else { 16 };
    cfg.compact() && cfg.lang <= 2 && (minimum..=16_000).contains(&length)
}
use crate::hotkeys::{self, set_keys, BASE};
const GREY: u32 = 0xeef0f1;
const DARK: u32 = 0x24292d;
const WHITE: u32 = 0xffffff;
thread_local! {static APP:RefCell<Option<App>>=const{RefCell::new(None)};}
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Settings,
    Keys,
    Manual,
    Read,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    Screen,
    Window(HWND),
    Pick,
    Region,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Refresh {
    Settled,
    Continuous,
}

// Two identical captures are stronger evidence than a quiet sampled hash.
// Limit the fast path to local work and leave the browser's delayed
// accessibility check and the remote capture cadence alone.
fn stable_local_scan(quiet: Duration, since_scan: Option<Duration>) -> bool {
    quiet >= Duration::from_millis(24) && since_scan.is_none_or(|d| d >= Duration::from_millis(60))
}

// The first local capture already follows the UI hide delay. Subsequent
// movement on a large display must settle before we spend CPU on OCR.
fn immediate_scan(
    pixels: i64,
    first: bool,
    pending: bool,
    since_change: Duration,
    since_scan: Duration,
) -> bool {
    first
        || pixels <= 1_000_000
            && !pending
            && since_change >= Duration::from_millis(70)
            && since_scan >= Duration::from_millis(75)
}

// When the last change cost less than half a sampling interval (e.g.
// an overlay disappeared), let a small panel use the next capture.
// A single expensive read puts subsequent motion back on the paced path.
fn follow_cheap_scan(pixels: i64, pending: bool, cost: Duration, since_scan: Duration) -> bool {
    !pending
        && pixels <= 640_000
        && cost < Duration::from_millis(12)
        && since_scan >= Duration::from_millis(24)
}

// Use the first quiet interval after a change. Under continuous motion,
// finish one pass so a fixed subtitle or toolbar cannot starve indefinitely.
fn refresh_due(
    quiet: Duration,
    pending: Duration,
    since_scan: Option<Duration>,
    browser_check: bool,
) -> Option<Refresh> {
    if since_scan.is_some_and(|d| d < Duration::from_millis(245)) {
        return None;
    }
    if quiet >= Duration::from_millis(if browser_check { 205 } else { 92 }) {
        Some(Refresh::Settled)
    } else if pending >= Duration::from_millis(if since_scan.is_some() { 580 } else { 320 }) {
        Some(Refresh::Continuous)
    } else {
        None
    }
}

// Leave a window's shortcuts visible when the work area has room.
fn outside_window(y: i32, h: i32, bar: i32, top: i32, bottom: i32) -> Option<i32> {
    [y + h + 6, y - bar - 6]
        .into_iter()
        .find(|&t| t >= top && t + bar <= bottom)
}

fn bar_follows_window<M: Eq>(
    before: Area,
    after: Area,
    manual: bool,
    display: impl Fn(Area) -> M,
) -> bool {
    !manual && before != after && display(before) != display(after)
}

fn display_for(bounds: Area) -> HMONITOR {
    unsafe { MonitorFromRect(&paint::rect(bounds), MONITOR_DEFAULTTONEAREST) }
}

struct Form {
    recording: Cell<Option<usize>>,
    shortcuts: RefCell<[String; 5]>,
    hw: HWND,
    page: Page,
    font: HFONT,
    scale: f32,
}
impl Drop for Form {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hw);
            DeleteObject(self.font);
        }
    }
}
unsafe fn caption(hw: HWND, s: &str) {
    SetWindowTextW(hw, wide(s).as_ptr());
}
unsafe fn value(hw: HWND) -> String {
    let mut buf = vec![0u16; GetWindowTextLengthW(hw) as usize + 1];
    let n = GetWindowTextW(hw, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n as usize])
}

fn reading_rows(visible: &[Line]) -> Vec<Line> {
    let mut rows = visible.to_vec();
    if rows.iter().any(|l| l.cell.is_some_and(|c| c.log.is_some())) {
        rows.sort_by_key(|l| (l.rect.1, l.rect.0));
    } else {
        crate::vision::reading_order(&mut rows);
    }
    rows
}

const PARAGRAPH: &str = "\r\n\r\n";

fn reader_field(row: &Line, id: i32) -> &str {
    if id == 73 {
        &row.text
    } else {
        &row.translated
    }
}

fn reader_text(rows: &[Line], id: i32, separator: &str) -> String {
    rows.iter()
        .map(|row| reader_field(row, id))
        .collect::<Vec<_>>()
        .join(separator)
}

// EDIT positions count UTF-16 units, including CRLF. A reader paragraph can
// move when earlier translations arrive. Manual input retains its hard lines.
fn reader_spans(rows: &[Line], id: i32) -> impl Iterator<Item = (&Line, Range<usize>)> {
    rows.iter().scan(0, move |start, row| {
        let end = *start + reader_field(row, id).encode_utf16().count();
        let span = *start..end;
        *start = end + PARAGRAPH.len();
        Some((row, span))
    })
}

fn manual_span(text: &[u16], line: usize) -> Range<usize> {
    let mut lines = text.split_inclusive(|&u| u == 10);
    let start = lines.by_ref().take(line).map(|s| s.len()).sum::<usize>();
    start..start + lines.next().map_or(0, |s| s.len())
}

type ReaderChange<'a> = Option<(&'a [Line], &'a [Line], i32)>;

fn remap_offset(
    old: &[u16],
    new: &[u16],
    pos: usize,
    rows: ReaderChange<'_>,
    selection_end: bool,
) -> Option<usize> {
    let (from, to) = if let Some((before, after, id)) = rows {
        // The exclusive end belongs to the last selected unit, even at a paragraph boundary.
        let anchor = pos.saturating_sub(usize::from(selection_end));
        let (row, from) =
            reader_spans(before, id).find(|(_, span)| anchor < span.end + PARAGRAPH.len())?;
        let (_, to) =
            reader_spans(after, id).find(|(l, _)| l.rect == row.rect && l.text == row.text)?;
        (from, to)
    } else {
        let line = old.get(..pos)?.iter().filter(|&&u| u == 10).count();
        (manual_span(old, line), manual_span(new, line))
    };
    if pos >= from.end {
        return Some((to.end + pos - from.end).min(new.len()));
    }
    let a = old.get(from.clone())?;
    let b = new.get(to.clone())?;
    let local = pos - from.start;
    let mut offset = if !b.starts_with(&a[..local]) && b.ends_with(&a[local..]) {
        b.len() - (a.len() - local)
    } else {
        local.min(b.len())
    };
    // An old caret offset can fall inside a new surrogate pair.
    if offset > 0 && matches!(b.get(offset).copied(), Some(0xdc00..=0xdfff)) {
        offset -= 1;
    }
    Some(to.start + offset)
}

unsafe fn edit_selection(ed: HWND) -> (usize, usize) {
    let (mut a, mut b) = (0u32, 0u32);
    SendMessageW(
        ed,
        EM_GETSEL,
        (&mut a as *mut u32) as usize,
        (&mut b as *mut u32) as isize,
    );
    (a as usize, b as usize)
}

unsafe fn update_output(ed: HWND, text: &str, rows: ReaderChange<'_>) {
    let old = value(ed);
    if old == text {
        return;
    }
    if old.is_empty() {
        caption(ed, text);
        return;
    }
    let old: Vec<_> = old.encode_utf16().collect();
    let new: Vec<_> = text.encode_utf16().collect();
    let remap = |i| remap_offset(&old, &new, i, rows, false);
    let (a, b) = edit_selection(ed);
    let mapped = if a == 0 && b == 0 { Some(0) } else { remap(a) };
    let start = mapped.unwrap_or(0);
    // Do not leave different text selected when a translation replaces it.
    let end = mapped
        .filter(|_| a < b)
        .and_then(|_| remap_offset(&old, &new, b, rows, true))
        .filter(|&end| old.get(a..b) == new.get(start..end))
        .unwrap_or(start);
    let top = SendMessageW(ed, EM_GETFIRSTVISIBLELINE, 0, 0);
    let anchor = if top > 0 {
        let first = SendMessageW(ed, EM_LINEINDEX, top as usize, 0);
        usize::try_from(first).ok().and_then(remap)
    } else {
        None
    };
    caption(ed, text);
    SendMessageW(ed, EM_SETSEL, start, end as isize);
    let target = anchor
        .map(|i| SendMessageW(ed, EM_LINEFROMCHAR, i, 0))
        .filter(|&line| line >= 0)
        .unwrap_or(top);
    SendMessageW(
        ed,
        EM_LINESCROLL,
        0,
        target - SendMessageW(ed, EM_GETFIRSTVISIBLELINE, 0, 0),
    );
}

unsafe fn area(hw: HWND) -> Area {
    let mut r = zeroed();
    GetClientRect(hw, &mut r);
    let mut p = POINT { x: 0, y: 0 };
    ClientToScreen(hw, &mut p);
    (p.x, p.y, r.right, r.bottom)
}
unsafe fn monitor(work: bool) -> Area {
    let mut pt = zeroed();
    GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = zeroed();
    info.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut info);
    let r = if work { info.rcWork } else { info.rcMonitor };
    (r.left, r.top, r.right - r.left, r.bottom - r.top)
}
unsafe fn show(hw: HWND) {
    ShowWindow(
        hw,
        if IsIconic(hw) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    // The shell can override the very first ShowWindow via STARTUPINFO.
    if IsWindowVisible(hw) == 0 || IsIconic(hw) != 0 {
        ShowWindow(hw, SW_RESTORE);
    }
    SetForegroundWindow(hw);
    redraw(hw);
}
fn fit_to_work_area((x, y, w, h): Area, (left, top, width, height): Area) -> Area {
    let w = w.clamp(1, width.max(1));
    let h = h.clamp(1, height.max(1));
    if x >= left && y >= top && x + w <= left + width && y + h <= top + height {
        (x, y, w, h)
    } else {
        (left + (width - w) / 2, top + (height - h) / 2, w, h)
    }
}
// A second launch may come from another display, or after a display was removed.
unsafe fn reopen(hw: HWND) {
    show(hw);
    let mut rect: RECT = zeroed();
    if IsZoomed(hw) == 0 && GetWindowRect(hw, &mut rect) != 0 {
        let current = (
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        );
        let target = fit_to_work_area(current, monitor(true));
        if target != current {
            SetWindowPos(
                hw,
                HWND_TOP,
                target.0,
                target.1,
                target.2,
                target.3,
                SWP_SHOWWINDOW,
            );
        }
    }
    BringWindowToTop(hw);
    SetForegroundWindow(hw);
    redraw(hw);
}
unsafe fn redraw(hw: HWND) {
    InvalidateRect(hw, null(), 0);
}
unsafe fn popup(hw: HWND, r: Area) {
    SetWindowPos(
        hw,
        HWND_TOPMOST,
        r.0,
        r.1,
        r.2,
        r.3,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    redraw(hw);
}
unsafe fn menu(hw: HWND, items: &[(usize, &str)]) -> usize {
    let m = CreatePopupMenu();
    let mut pt = zeroed();
    GetCursorPos(&mut pt);
    for (id, label) in items {
        AppendMenuW(m, MF_STRING, *id, wide(label).as_ptr());
    }
    SetForegroundWindow(hw);
    let id = TrackPopupMenu(
        m,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hw,
        null(),
    ) as usize;
    DestroyMenu(m);
    id
}
unsafe fn copy_text(hw: HWND, text: &str) {
    if text.is_empty() || OpenClipboard(hw) == 0 {
        return;
    }
    let data = wide(text);
    let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
    if !mem.is_null() {
        let p = GlobalLock(mem);
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u16, data.len());
            GlobalUnlock(mem);
            EmptyClipboard();
            if SetClipboardData(13, mem).is_null() {
                GlobalFree(mem);
            }
        } else {
            GlobalFree(mem);
        }
    }
    CloseClipboard();
}
unsafe fn window(title: &str, style: u32, ex: u32, w: i32, h: i32) -> HWND {
    let (x, y, mw, mh) = monitor(true);
    let scale = GetDpiForSystem() as f32 / 96.;
    let w = (w as f32 * scale) as i32;
    let h = (h as f32 * scale) as i32;
    CreateWindowExW(
        ex,
        wide(CLASS).as_ptr(),
        wide(title).as_ptr(),
        style,
        x + (mw - w).max(0) / 2,
        y + (mh - h).max(0) / 2,
        w.min(mw),
        h.min(mh),
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    )
}
impl Form {
    unsafe fn refresh_keys(&self) {
        for (i, s) in self.shortcuts.borrow().iter().enumerate() {
            self.set(
                50 + i as i32,
                if self.recording.get() == Some(i) {
                    "请按新键…"
                } else {
                    hotkeys::label(s)
                },
            );
        }
    }
    unsafe fn record(&self, vk: u16, mods: u32) -> bool {
        let Some(i) = self.recording.get() else {
            return false;
        };
        if GetForegroundWindow() != self.hw || GetFocus() != self.item(50 + i as i32) {
            return false;
        }
        if matches!(
            vk,
            VK_CONTROL
                | VK_SHIFT
                | VK_MENU
                | VK_LWIN
                | VK_RWIN
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_LMENU
                | VK_RMENU
        ) {
            return true;
        }
        if vk == VK_ESCAPE && mods == 0 {
            self.recording.set(None);
            self.refresh_keys();
            self.set(30, "已取消这次改键。");
            return true;
        }
        let Some(key) = hotkeys::name(vk, mods) else {
            self.set(30, "这个键无法单独使用，请换一个键。");
            return true;
        };
        self.recording.set(None);
        self.shortcuts.borrow_mut()[i] = key.clone();
        self.refresh_keys();
        let conflict = self
            .shortcuts
            .borrow()
            .iter()
            .enumerate()
            .find_map(|(j, k)| (i != j && hotkeys::parse(k) == hotkeys::parse(&key)).then_some(j));
        if let Some(j) = conflict {
            self.set(
                30,
                &format!("和“{}”重复，请改一个再保存。", hotkeys::ACTIONS[j]),
            );
        } else {
            self.set(
                30,
                &format!(
                    "{}已选 {}，点“保存”生效。",
                    hotkeys::ACTIONS[i],
                    hotkeys::label(&key)
                ),
            );
        }
        true
    }
    unsafe fn item(&self, id: i32) -> HWND {
        GetDlgItem(self.hw, id)
    }
    unsafe fn get(&self, id: i32) -> String {
        value(self.item(id))
    }
    unsafe fn set(&self, id: i32, text: &str) {
        caption(self.item(id), text)
    }
    unsafe fn make(&self, id: i32, kind: &str, s: &str, r: Area, style: u32) -> HWND {
        let scale = |x: i32| (x as f32 * self.scale) as i32;
        let child = CreateWindowExW(
            if kind == "EDIT" { WS_EX_CLIENTEDGE } else { 0 },
            wide(kind).as_ptr(),
            wide(s).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            scale(r.0),
            scale(r.1),
            scale(r.2),
            scale(r.3),
            self.hw,
            id as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(child, WM_SETFONT, self.font as usize, 1);
        child
    }
    unsafe fn button(&self, id: i32, s: &str, r: Area) {
        self.make(id, "BUTTON", s, r, WS_TABSTOP);
    }
    unsafe fn label(&self, id: i32, s: &str, r: Area) {
        self.make(id, "STATIC", s, r, 0);
    }
    unsafe fn edit(&self, id: i32, s: &str, r: Area, more: i32) {
        self.make(id, "EDIT", s, r, WS_TABSTOP | more as u32);
    }
    unsafe fn choice(&self, id: i32, options: &[&str], sel: usize, r: Area) {
        let child = self.make(
            id,
            "COMBOBOX",
            "",
            r,
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
        );
        for s in options {
            SendMessageW(child, CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(child, CB_SETCURSEL, sel, 0);
    }
    unsafe fn pick(&self, id: i32) -> usize {
        SendMessageW(self.item(id), CB_GETCURSEL, 0, 0).max(0) as usize
    }
    unsafe fn remote(&self) {
        let profile = Profile::from_index(self.pick(20));
        let on = !profile.local();
        let custom_file = profile == Profile::Gguf;
        for id in [26, 37] {
            ShowWindow(self.item(id), if custom_file { SW_SHOW } else { SW_HIDE });
        }
        for id in [22, 23, 24, 32, 33, 34, 41] {
            ShowWindow(self.item(id), if on { SW_SHOW } else { SW_HIDE });
        }
        self.set(
            30,
            match profile {
                Profile::Compact => "轻量模型在本机运行，需要兼容的 NVIDIA 显卡。",
                Profile::Gguf => "模型放在 models\\hunyuan-engine，下面只填文件名。",
                Profile::Chat | Profile::Translation => {
                    "文字会发给所填服务。换地址后请重新填写密钥。"
                }
            },
        );
        let y = if on {
            251
        } else if custom_file {
            177
        } else {
            140
        };
        let n = |v: i32| (v as f32 * self.scale) as i32;
        for (id, off) in [(35, 0), (25, 27), (40, 126), (42, 126)] {
            SetWindowPos(
                self.item(id),
                null_mut(),
                n(if id == 40 { 392 } else { 22 }),
                n(y + off),
                0,
                0,
                SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        let mut rect = zeroed();
        GetWindowRect(self.hw, &mut rect);
        let decor = rect.bottom - rect.top - area(self.hw).3;
        SetWindowPos(
            self.hw,
            null_mut(),
            0,
            0,
            rect.right - rect.left,
            n(y + 182) + decor,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        redraw(self.hw);
    }
    unsafe fn config(&self, old: &Config) -> Config {
        let mut c = old.clone();
        if self.page == Page::Settings {
            c.mode = Profile::from_index(self.pick(20));
            c.lang = self.pick(21);
            c.url = self.get(22).trim().into();
            c.model = self.get(23).trim().into();
            c.gguf = self.get(26).trim().into();
            c.key = self.get(24).trim().into();
            c.glossary = self.get(25);
        } else if self.page == Page::Keys {
            c.keys = self.shortcuts.borrow().clone();
        }
        c
    }
    unsafe fn open(page: Page, c: &Config, source: &str, translated: &str) -> Self {
        let f = Self::build(page, c, source, translated);
        show(f.hw);
        if page == Page::Manual {
            SetFocus(f.item(73));
        }
        f
    }
    unsafe fn build(page: Page, c: &Config, source: &str, translated: &str) -> Self {
        let (title, w, h) = match page {
            Page::Settings => ("翻译设置", 552, 492),
            Page::Keys => ("快捷键", 490, 423),
            Page::Manual => ("输入文字", 815, 529),
            Page::Read => ("看全文", 940, 670),
        };
        let big = matches!(page, Page::Manual | Page::Read);
        let hw = window(
            title,
            WS_OVERLAPPED
                | WS_CAPTION
                | WS_SYSMENU
                | WS_CLIPCHILDREN
                | if big {
                    WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX
                } else {
                    0
                },
            0,
            w,
            h,
        );
        let scale = GetDpiForWindow(hw) as f32 / 96.;
        let f = Self {
            recording: Cell::new(None),
            shortcuts: RefCell::new(c.keys.clone()),
            hw,
            page,
            scale,
            font: paint::font(((if big { 18. } else { 16. }) * scale) as i32, false),
        };
        if page != Page::Keys && !(page == Page::Read && c.remote_view) {
            SetWindowDisplayAffinity(hw, WDA_EXCLUDEFROMCAPTURE);
        }
        match page {
            Page::Settings => {
                f.label(30, "", (22, 14, 490, 27));
                f.label(31, "翻译方式", (22, 53, 105, 28));
                f.label(36, "外文种类", (22, 94, 105, 28));
                f.choice(
                    20,
                    &Profile::ALL.map(Profile::label),
                    c.mode.index(),
                    (136, 48, 375, 255),
                );
                f.choice(21, &NAMES, c.lang, (136, 89, 375, 310));
                for (i, (name, t)) in [
                    ("接口地址", &c.url),
                    ("模型名称", &c.model),
                    ("密钥（可空）", &c.key),
                ]
                .into_iter()
                .enumerate()
                {
                    let k = i as i32;
                    f.label(32 + k, name, (22, 134 + 38 * k, 105, 28));
                    f.edit(
                        22 + k,
                        t,
                        (136, 129 + 38 * k, 375, 30),
                        ES_AUTOHSCROLL | if k == 2 { ES_PASSWORD } else { 0 },
                    );
                }
                f.label(37, "模型文件名", (22, 134, 105, 28));
                f.edit(26, &c.gguf, (136, 129, 375, 30), ES_AUTOHSCROLL);
                f.label(
                    35,
                    "自定义翻译（可不填）    例如   feed rate=进给速度",
                    (22, 251, 488, 27),
                );
                f.edit(
                    25,
                    &c.glossary,
                    (22, 278, 489, 83),
                    ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | WS_VSCROLL as i32,
                );
                f.button(40, "保存", (392, 377, 119, 38));
                f.button(41, "测试连接", (238, 377, 134, 38));
                f.button(42, "快捷键", (22, 377, 123, 38));
                f.remote();
            }
            Page::Keys => {
                f.label(
                    30,
                    "点中间的按键，再按你想用的键。按 Esc 取消改键。",
                    (20, 14, 444, 32),
                );
                for (i, name) in hotkeys::ACTIONS.iter().enumerate() {
                    let y = 55 + i as i32 * 47;
                    f.label(70 + i as i32, name, (22, y + 4, 115, 30));
                    f.button(50 + i as i32, hotkeys::label(&c.keys[i]), (138, y, 221, 35));
                    f.button(60 + i as i32, "停用", (370, y, 80, 35));
                }
                f.button(43, "恢复默认", (22, 313, 147, 41));
                f.button(40, "保存", (328, 313, 122, 41));
            }
            _ => {
                let multi = ES_AUTOVSCROLL | ES_MULTILINE | ES_WANTRETURN | WS_VSCROLL as i32;
                f.label(
                    71,
                    if page == Page::Manual {
                        "输入外文"
                    } else {
                        "原文"
                    },
                    (0, 0, 1, 1),
                );
                f.label(72, "中文", (0, 0, 1, 1));
                f.edit(
                    73,
                    source,
                    (0, 0, 1, 1),
                    multi | if page == Page::Read { ES_READONLY } else { 0 },
                );
                f.edit(74, translated, (0, 0, 1, 1), multi | ES_READONLY);
                f.label(
                    30,
                    if page == Page::Manual && !c.local() {
                        "点翻译后，文字会发到联网服务。"
                    } else {
                        ""
                    },
                    (0, 0, 1, 1),
                );
                f.button(44, "复制中文", (0, 0, 1, 1));
                f.button(
                    45,
                    if page == Page::Manual {
                        "翻译"
                    } else {
                        "返回网页"
                    },
                    (0, 0, 1, 1),
                );
                f.layout();
            }
        }
        f
    }
    // Exercise the real controls without showing a window or reading saved credentials.
    unsafe fn check_profiles() -> Result<()> {
        let cfg = Config::default();
        let form = Self::build(Page::Settings, &cfg, "", "");
        let combo = form.item(20);
        if SendMessageW(combo, CB_GETCOUNT, 0, 0) != Profile::ALL.len() as isize
            || form.config(&cfg).mode != Profile::Compact
        {
            return Err("翻译方式列表或默认选项错误".into());
        }
        // The parent is intentionally hidden. Check each control's own visibility.
        let shown = |id| GetWindowLongW(form.item(id), GWL_STYLE) as u32 & WS_VISIBLE != 0;
        for profile in Profile::ALL {
            SendMessageW(combo, CB_SETCURSEL, profile.index(), 0);
            form.remote();
            if form.get(20) != profile.label()
                || form.config(&cfg).mode != profile
                || shown(26) != (profile == Profile::Gguf)
                || [22, 23, 24, 41]
                    .iter()
                    .any(|&id| shown(id) == profile.local())
            {
                return Err(format!("翻译设置检查失败：{}", profile.label()));
            }
        }
        Ok(())
    }
    unsafe fn reader_dpi(&mut self, dpi: u32) {
        if !matches!(self.page, Page::Read | Page::Manual) || dpi == 0 {
            return;
        }
        let scale = dpi as f32 / 96.;
        if self.scale != scale {
            let replacement = paint::font((18. * scale) as i32, false);
            if replacement.is_null() {
                return;
            }
            let mut child = GetWindow(self.hw, GW_CHILD);
            while !child.is_null() {
                SendMessageW(child, WM_SETFONT, replacement as usize, 1);
                child = GetWindow(child, GW_HWNDNEXT);
            }
            DeleteObject(self.font);
            self.font = replacement;
            self.scale = scale;
        }
        // SetWindowPos can send WM_SIZE before the outer app borrow ends.
        self.layout();
    }
    unsafe fn layout(&self) {
        if !matches!(self.page, Page::Read | Page::Manual) {
            return;
        }
        let (_, _, w, h) = area(self.hw);
        let s = self.scale;
        let w = (w as f32 / s) as i32;
        let h = (h as f32 / s) as i32;
        let mv = |id, r: Area| {
            let n = |v: i32| (v as f32 * s) as i32;
            MoveWindow(self.item(id), n(r.0), n(r.1), n(r.2), n(r.3), 1);
        };
        let flip = self.page == Page::Read;
        let l = if flip { 72 } else { 71 };
        let r = if flip { 71 } else { 72 };
        if w >= 670 {
            let a = (w - 54) / 2;
            mv(l, (18, 14, a, 28));
            mv(r, (36 + a, 14, a, 28));
            mv(l + 2, (18, 46, a, h - 116));
            mv(r + 2, (36 + a, 46, a, h - 116));
        } else {
            let a = (h - 140) / 2;
            mv(l, (14, 8, w - 28, 26));
            mv(l + 2, (14, 36, w - 28, a));
            mv(r, (14, 42 + a, w - 28, 26));
            mv(r + 2, (14, 70 + a, w - 28, a));
        }
        mv(30, (16, h - 58, (w - 309).max(1), 48));
        mv(44, (w - 279, h - 55, 120, 40));
        mv(45, (w - 144, h - 55, 126, 40));
    }
}

struct App {
    home: HWND,
    bar: HWND,
    cover: HWND,
    picker: HWND,
    icon: HICON,
    taskbar_created: u32,
    background: bool,
    form: Option<Form>,
    cfg: Config,
    worker: Worker,
    mode: Mode,
    status: String,
    hot: usize,
    buttons: Vec<(usize, Area)>,
    bar_buttons: Vec<(usize, Area)>,
    bounds: Area,
    drag: Option<POINT>,
    cursor: POINT,
    original: bool,
    retry: bool,
    last_capture: Instant,
    capture: crate::capture::Capture,
    still: Instant,
    changed_since: Instant,
    last_scan: Instant,
    scan_cost: Duration,
    refresh: Refresh,
    verify_scroll: Option<Instant>,
    hash: Vec<u32>,
    dirty: bool,
    busy: bool,
    sample: Option<Arc<Frame>>,
    last: Option<Arc<Frame>>,
    lines: Vec<Line>,
    visible: Vec<Line>,
    log_history: crate::vision::LogHistory,
    painted: Vec<Line>,
    snap: Option<Arc<Frame>>,
    deadline: Option<(Instant, usize)>,
    bar_pos: Option<(i32, i32)>,
    bar_drag: Option<POINT>,
    home_buf: Option<Canvas>,
    bar_buf: Option<Canvas>,
    cover_buf: Option<Canvas>,
    picker_buf: Option<Canvas>,
    started: bool,
}
impl App {
    unsafe fn new(root: &Path, icon: HICON, testing: bool) -> Self {
        let home = window(crate::APP_NAME, WS_OVERLAPPEDWINDOW, 0, 1026, 670);
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let cover = window(
            &format!("{} · 中文", crate::APP_NAME),
            WS_POPUP,
            ex | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            1,
            1,
        );
        // Keep a taskbar entry even after the home window hides. The bar only
        // contains app controls, never source text, model replies or credentials.
        let bar = window(
            &format!("{} · 控制", crate::APP_NAME),
            WS_POPUP,
            WS_EX_APPWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            1,
            1,
        );
        let picker = window("拖动鼠标选出要翻译的地方", WS_POPUP, ex, 1, 1);
        SetLayeredWindowAttributes(cover, paint::CLEAR, 255, LWA_COLORKEY);
        SetWindowDisplayAffinity(cover, WDA_EXCLUDEFROMCAPTURE);
        let pref = 2u32;
        DwmSetWindowAttribute(
            home,
            DWMWA_WINDOW_CORNER_PREFERENCE as _,
            (&pref as *const u32).cast(),
            4,
        );
        let cfg = if testing {
            Config::default()
        } else {
            Config::load()
        };
        let status = if !testing && cfg.key_error && !cfg.local() {
            "已保存的联网密钥无法读取，请在设置中重新填写。"
        } else if cfg.remote_view && cfg.local() {
            REMOTE_HINT
        } else if cfg.local() {
            "不用联网，点一下就能翻译。"
        } else {
            "正在使用联网翻译。"
        };
        let mut initial = status.to_owned();
        if !testing {
            if let Err(err) = set_keys(home, &cfg.keys) {
                initial = err;
            }
        }
        let now = Instant::now();
        let app = Self {
            home,
            bar,
            cover,
            picker,
            icon,
            taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            background: false,
            form: None,
            cfg,
            worker: if testing {
                Worker::start(root.into())
            } else {
                Worker::start_persistent(root.into())
            },
            mode: Mode::Idle,
            status: initial,
            hot: 0,
            buttons: vec![],
            bar_buttons: vec![],
            bounds: (0, 0, 1, 1),
            drag: None,
            cursor: zeroed(),
            original: false,
            retry: false,
            last_capture: now,
            capture: Default::default(),
            still: now,
            changed_since: now,
            last_scan: now,
            scan_cost: Duration::MAX,
            refresh: Refresh::Settled,
            verify_scroll: None,
            hash: vec![],
            dirty: false,
            busy: false,
            sample: None,
            last: None,
            lines: vec![],
            visible: vec![],
            log_history: Default::default(),
            painted: vec![],
            snap: None,
            deadline: None,
            bar_pos: None,
            bar_drag: None,
            home_buf: None,
            bar_buf: None,
            cover_buf: None,
            picker_buf: None,
            started: false,
        };
        // The result stays in the channel. The window message only wakes the
        // UI, which still checks the task id and polls if posting ever fails.
        let target = home as usize;
        app.worker.on_output(move || {
            PostMessageW(target as HWND, TRANSLATION_READY, 0, 0);
        });
        if !testing {
            app.tray(NIM_ADD);
        }
        app
    }
    unsafe fn tray(&self, action: u32) -> bool {
        let mut d: NOTIFYICONDATAW = zeroed();
        d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = self.home;
        d.uID = 1;
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        d.uCallbackMessage = TRAY;
        d.hIcon = self.icon;
        for (a, b) in d
            .szTip
            .iter_mut()
            .zip(wide(&format!("{} · 点击打开", crate::APP_NAME)))
        {
            *a = b;
        }
        Shell_NotifyIconW(action, &d) != 0
    }
    unsafe fn hide_home(&mut self) {
        if let Some(f) = &self.form {
            // Keep unsaved edits accessible and never hide a shortcut recorder.
            reopen(f.hw);
            return;
        }
        if !self.tray(NIM_MODIFY) && !self.tray(NIM_ADD) {
            self.say("右下角图标暂时不可用，已缩小到任务栏。");
            ShowWindow(self.home, SW_MINIMIZE);
            return;
        }
        self.background = true;
        if self.mode != Mode::Idle || self.deadline.is_some() {
            self.stop(false);
        } else {
            self.schedule_standby();
        }
        ShowWindow(self.home, SW_HIDE);
    }
    unsafe fn schedule_standby(&self) {
        KillTimer(self.home, 1);
        // Coalesce a switch between capture modes. An explicit stop in
        // compact mode should return the video memory promptly.
        let grace = if self.cfg.compact() { 250 } else { 15_000 };
        SetTimer(self.home, STANDBY, grace, None);
    }
    unsafe fn form_standby(&self) {
        // Keep the text controls intact and polling while the user reads.
        // A new edit or result extends the burst without keeping the
        // inference engine resident for the lifetime of the form.
        if self.cfg.compact() && self.mode == Mode::Idle && self.form.is_some() {
            SetTimer(self.home, STANDBY, 8_000, None);
        }
    }
    unsafe fn open_home(&mut self) {
        if let Some(f) = &self.form {
            reopen(f.hw);
            return;
        }
        self.background = false;
        if self.mode != Mode::Idle || self.deadline.is_some() {
            self.stop(false);
        }
        reopen(self.home);
    }
    unsafe fn say(&mut self, s: &str) {
        self.status = s.to_string();
        redraw(self.home);
        redraw(self.bar);
    }
    unsafe fn stop(&mut self, restore: bool) {
        SetWindowDisplayAffinity(self.home, WDA_NONE);
        self.worker.interrupt();
        self.deadline = None;
        self.verify_scroll = None;
        self.busy = false;
        self.dirty = false;
        self.mode = Mode::Idle;
        self.lines.clear();
        self.visible.clear();
        self.log_history = Default::default();
        self.painted.clear();
        self.snap = None;
        self.sample = None;
        self.last = None;
        self.capture = Default::default();
        self.hash.clear();
        self.original = false;
        self.retry = false;
        self.bar_pos = None;
        self.drag = None;
        self.bar_drag = None;
        self.started = false;
        self.scan_cost = Duration::MAX;
        for h in [self.bar, self.cover, self.picker] {
            ShowWindow(h, SW_HIDE);
        }
        self.cover_buf = None;
        self.picker_buf = None;
        if matches!(self.form.as_ref().map(|f| f.page), Some(Page::Read)) {
            self.form = None
        }
        self.say("已停止翻译。");
        if restore && !self.background {
            show(self.home)
        }
        self.schedule_standby();
    }
    unsafe fn begin(&mut self, operation: usize) {
        if !self.cfg.local() && crate::engine::Server::remote(&self.cfg).is_err() {
            self.settings(Page::Settings);
            return;
        }
        let bounds = monitor(false);
        let before = GetForegroundWindow();
        self.stop(false);
        KillTimer(self.home, STANDBY);
        let interval = if self.cfg.local() && !self.cfg.remote_view {
            30
        } else {
            55
        };
        SetTimer(self.home, 1, interval, None);
        self.form = None;
        self.bounds = bounds;
        if operation == 1 && IsWindowVisible(self.home) != 0 {
            self.say("正在启动翻译…");
            if !self.place_bar() {
                return;
            }
        }
        ShowWindow(self.home, SW_HIDE);
        // Never read our own controls if the tray reopens the UI during capture.
        SetWindowDisplayAffinity(self.home, WDA_EXCLUDEFROMCAPTURE);
        // Overlap startup with the short delay for hiding our UI. Explicit
        // selection and directly readable pages can skip model loading.
        let direct = operation != 2 && crate::web::browser().is_some();
        if !direct {
            self.worker.prepare_screen(&self.cfg, operation == 2);
        }
        if operation == 3 && before != self.home && self.good_window(before) {
            self.set_mode(Mode::Window(before));
            return;
        }
        let delay = if operation == 1 && self.cfg.compact() && !self.cfg.remote_view && !direct {
            80
        } else {
            170
        };
        self.deadline = Some((Instant::now() + Duration::from_millis(delay), operation));
    }
    unsafe fn good_window(&self, h: HWND) -> bool {
        if h.is_null()
            || IsWindow(h) == 0
            || IsIconic(h) != 0
            || h == GetDesktopWindow()
            || h == GetShellWindow()
        {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        let mut name = [0u16; 128];
        let len = GetClassNameW(h, name.as_mut_ptr(), 128);
        pid != GetCurrentProcessId()
            && !matches!(
                String::from_utf16_lossy(&name[..len as usize]).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            )
    }
    unsafe fn delayed_start(&mut self, op: usize) {
        match op {
            2 => match Frame::grab(self.bounds, None, Area::default()) {
                Ok(f) => {
                    self.snap = Some(f);
                    self.begin_pick()
                }
                Err(s) => self.fail(&s),
            },
            3 => {
                let target = GetForegroundWindow();
                if self.good_window(target) {
                    self.set_mode(Mode::Window(target))
                } else {
                    self.fail("请先打开要翻译的网页，再点“只翻一个窗口”。")
                }
            }
            _ => self.set_mode(Mode::Screen),
        }
    }
    unsafe fn fail(&mut self, s: &str) {
        self.background = false;
        self.stop(true);
        self.say(s)
    }
    unsafe fn begin_pick(&mut self) {
        let Some(f) = &self.snap else { return };
        self.worker.interrupt();
        self.busy = false;
        self.lines.clear();
        self.visible.clear();
        self.mode = Mode::Pick;
        self.drag = None;
        self.bounds = f.area;
        ShowWindow(self.bar, SW_HIDE);
        ShowWindow(self.cover, SW_HIDE);
        popup(self.picker, self.bounds);
        SetForegroundWindow(self.picker);
        SetFocus(self.picker);
    }
    fn selection(&self) -> Area {
        let Some(a) = self.drag else {
            return (0, 0, 0, 0);
        };
        let b = self.cursor;
        let x1 = a.x.min(b.x).clamp(0, self.bounds.2);
        let y1 = a.y.min(b.y).clamp(0, self.bounds.3);
        let x2 = a.x.max(b.x).clamp(0, self.bounds.2);
        let y2 = a.y.max(b.y).clamp(0, self.bounds.3);
        (x1, y1, x2 - x1, y2 - y1)
    }
    unsafe fn picked(&mut self) {
        let (x, y, w, h) = self.selection();
        self.drag = None;
        if w < 12 || h < 10 {
            redraw(self.picker);
            return;
        }
        let Some(full) = &self.snap else { return };
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for row in y..y + h {
            let i = ((row * full.area.2 + x) * 4) as usize;
            data.extend_from_slice(&full.data[i..i + (w * 4) as usize]);
        }
        self.bounds = (x + full.area.0, y + full.area.1, w, h);
        let image = Arc::new(Frame {
            area: self.bounds,
            data,
        });
        ShowWindow(self.picker, SW_HIDE);
        self.set_mode(Mode::Region);
        if self.mode != Mode::Region {
            return;
        }
        self.last = Some(image.clone());
        self.submit(Work::Screen(image));
    }
    unsafe fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.original = false;
        self.retry = false;
        self.dirty = true;
        self.hash.clear();
        self.still = Instant::now();
        self.changed_since = self.still;
        self.started = false;
        self.bar_pos = None;
        let affinity = if self.cfg.remote_view {
            WDA_NONE
        } else {
            WDA_EXCLUDEFROMCAPTURE
        };
        if SetWindowDisplayAffinity(self.cover, affinity) == 0 && mode != Mode::Region {
            self.fail("当前桌面不支持持续翻译，请点“只翻一块”。");
            return;
        }
        if let Mode::Window(w) = mode {
            if !self.update_window(w) {
                return;
            }
        }
        if self.bounds.2 <= 0 || self.bounds.3 <= 0 {
            self.fail("看不到选中的窗口。");
            return;
        }
        self.say("正在读屏幕…");
        self.place_bar();
    }
    unsafe fn pause_target(&mut self) {
        if self.busy {
            self.worker.interrupt();
            self.busy = false;
        }
        self.verify_scroll = None;
        self.dirty = true;
        self.hash.clear();
        self.sample = None;
        self.last = None;
        self.lines.clear();
        self.visible.clear();
        self.log_history = Default::default();
        ShowWindow(self.cover, SW_HIDE);
        ShowWindow(self.bar, SW_HIDE);
    }
    unsafe fn update_window(&mut self, hw: HWND) -> bool {
        if IsWindow(hw) == 0 {
            self.stop(true);
            return false;
        }
        if IsIconic(hw) != 0 || GetForegroundWindow() != hw {
            self.pause_target();
            return false;
        }
        let (x, y, w, h) = area(hw);
        let l = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let t = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let a = x.max(l);
        let b = y.max(t);
        let r = (x + w).min(l + GetSystemMetrics(SM_CXVIRTUALSCREEN));
        let d = (y + h).min(t + GetSystemMetrics(SM_CYVIRTUALSCREEN));
        if r <= a || d <= b {
            self.pause_target();
            return false;
        }
        let bounds = (a, b, r - a, d - b);
        if self.bounds != bounds {
            self.bounds = bounds;
            self.worker.interrupt();
            self.busy = false;
            self.dirty = true;
            self.hash.clear();
            self.sample = None;
            self.log_history = Default::default();
            self.lines.clear();
            self.visible.clear();
            ShowWindow(self.cover, SW_HIDE);
        }
        true
    }
    unsafe fn place_bar(&mut self) -> bool {
        let dpi = GetDpiForWindow(self.bar).max(96);
        self.position_bar(dpi);
        let new_dpi = GetDpiForWindow(self.bar).max(96);
        if new_dpi != dpi {
            self.position_bar(new_dpi);
        }
        if IsWindowVisible(self.bar) == 0 || IsIconic(self.bar) != 0 || area(self.bar).2 < 1 {
            self.fail("控制条没有显示，请重新开始翻译。");
            return false;
        }
        true
    }
    unsafe fn position_bar(&self, dpi: u32) {
        let scale = dpi as f32 / 96.;
        let width = if self.mode == Mode::Region { 556 } else { 476 };
        let (x, y, w, h) = self.bounds;
        let mon = display_for(self.bounds);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as _;
        GetMonitorInfoW(mon, &mut info);
        let a = info.rcWork;
        let bw = ((width as f32 * scale) as i32).min(a.right - a.left);
        let bh = (53.0 * scale) as i32;
        let (l, t) = self.bar_pos.unwrap_or_else(|| {
            if self.mode == Mode::Region {
                (
                    x,
                    if y + h + bh + 10 < a.bottom {
                        y + h + 6
                    } else {
                        y - bh - 6
                    },
                )
            } else {
                // Remote sessions often have both an IME and notifications
                // covering the lower right corner. Keep the buttons together.
                let right = (x + w).min(a.right);
                let left = if self.cfg.remote_view {
                    (x.max(a.left) + right - bw) / 2
                } else {
                    right - bw - 16
                };
                let margin = if self.cfg.remote_view { 24. } else { 64. };
                if matches!(self.mode, Mode::Window(_)) {
                    if let Some(t) = outside_window(y, h, bh, a.top, a.bottom) {
                        return (left, t);
                    }
                }
                let bottom = (y + h - 16).min(a.bottom - (margin * scale) as i32);
                (left, bottom - bh)
            }
        });
        if IsIconic(self.bar) != 0 {
            ShowWindow(self.bar, SW_SHOWNOACTIVATE);
        }
        popup(
            self.bar,
            (
                l.clamp(a.left, (a.right - bw).max(a.left)),
                t.clamp(a.top, (a.bottom - bh).max(a.top)),
                bw,
                bh,
            ),
        );
    }
    unsafe fn submit(&mut self, work: Work) {
        self.refresh = Refresh::Settled;
        let work = match work {
            Work::Screen(f) if matches!(self.mode, Mode::Screen | Mode::Window(_)) => {
                if let Some(hwnd) = crate::web::browser() {
                    Work::Browser(f, hwnd)
                } else {
                    Work::Screen(f)
                }
            }
            other => other,
        };
        let id = self.worker.interrupt();
        let cfg = if matches!(work, Work::Check) {
            self.form
                .as_ref()
                .map(|f| f.config(&self.cfg))
                .unwrap_or_else(|| self.cfg.clone())
        } else {
            self.cfg.clone()
        };
        if let (Work::Typed(text), Some(form)) = (&work, &self.form) {
            if form.page == Page::Manual {
                if let Some(answer) = crate::pipeline::ready_manual(text, &cfg) {
                    // The previous epoch is already invalid. A late reply
                    // from it cannot overwrite this edit.
                    self.busy = false;
                    self.retry = false;
                    update_output(form.item(74), &answer, None);
                    form.set(30, "翻译完成");
                    self.say("翻译完成");
                    return;
                }
            }
        }
        if let Work::Screen(f) | Work::Browser(f, _) = &work {
            self.sample = Some(f.clone());
            self.lines.clear();
            self.dirty = false;
            self.last_scan = Instant::now();
            self.scan_cost = Duration::MAX;
        }
        self.busy = true;
        self.retry = false;
        if let Err(reason) = self.worker.submit(Task {
            id,
            config: cfg,
            work,
        }) {
            self.fail(&reason)
        }
    }
    fn update_visible(&mut self) {
        let old = std::mem::take(&mut self.visible);
        let (Some(sample), Some(current)) = (&self.sample, &self.last) else {
            return;
        };
        sample.project_logs(current, &self.lines, &mut self.visible);
        for l in &self.lines {
            if !l.cell.is_some_and(|c| c.log.is_some()) && sample.matches_line(current, l) {
                self.visible.push(l.clone());
            }
        }
        // The last frame already verified these boxes. A partial reply may contain
        // only the toolbar, not the body of the page that is still being translated.
        if self.mode != Mode::Region && (self.busy || self.dirty || self.retry) {
            for line in &old {
                let (x, y, w, h) = line.rect;
                if !self.visible.iter().any(|l| {
                    let (a, b, c, d) = l.rect;
                    x < a + c && a < x + w && y < b + d && b < y + h
                }) {
                    self.visible.push(line.clone())
                }
            }
        }
        self.log_history.fill(current, &mut self.visible);
        if self
            .visible
            .iter()
            .any(|l| l.cell.is_some_and(|c| c.log.is_some()))
        {
            self.visible.sort_by_key(|l| (l.rect.1, l.rect.0));
        }
    }
    unsafe fn overlay(&mut self) {
        if matches!(self.mode, Mode::Idle | Mode::Pick) || self.form.is_some() {
            return;
        }
        if let Mode::Window(hw) = self.mode {
            if !self.update_window(hw) || self.hash.is_empty() {
                return;
            }
        }
        self.update_visible();
        if (self.original || self.visible.is_empty()) && self.mode != Mode::Region {
            ShowWindow(self.cover, SW_HIDE);
        } else {
            if self.mode != Mode::Region
                && self.visible == self.painted
                && IsWindowVisible(self.cover) != 0
            {
                return;
            }
            self.painted.clone_from(&self.visible);
            popup(self.cover, self.bounds);
            SetWindowPos(
                self.bar,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
    unsafe fn poll(&mut self) {
        if let Some((at, op)) = self.deadline {
            if Instant::now() >= at {
                self.deadline = None;
                self.delayed_start(op)
            }
        }
        let local = self.cfg.local() && !self.cfg.remote_view;
        // Keep the idle rate low. Avoid repeatedly copying a full 4K bitmap
        // on the GDI fallback path while a large window is moving.
        let pixels = i64::from(self.bounds.2) * i64::from(self.bounds.3);
        let cheap = local && (self.capture.verified || pixels <= 1_000_000);
        let burst = local
            && (cheap || pixels <= 2_500_000)
            && (self.dirty
                || self.changed_since.elapsed()
                    < Duration::from_millis(if cheap { 1200 } else { 550 }));
        let gap = if burst {
            24
        } else if self.dirty || cheap {
            48
        } else {
            96
        };
        if matches!(self.mode, Mode::Screen | Mode::Window(_))
            && self.form.is_none()
            && self.last_capture.elapsed() >= Duration::from_millis(gap)
        {
            self.last_capture = Instant::now();
            let follow = if let Mode::Window(h) = self.mode {
                let before = self.bounds;
                if !self.update_window(h) {
                    return;
                }
                bar_follows_window(
                    before,
                    self.bounds,
                    self.bar_pos.is_some() || self.bar_drag.is_some(),
                    display_for,
                )
            } else {
                false
            };
            if (follow || IsWindowVisible(self.bar) == 0 || IsIconic(self.bar) != 0)
                && !self.place_bar()
            {
                return;
            }
            let bar = area(self.bar);
            let frame = if self.cfg.remote_view {
                self.capture.remote_frame(
                    self.bounds,
                    self.last.as_ref(),
                    bar,
                    self.cover,
                    self.bar,
                )
            } else if self.cfg.compact() {
                self.capture
                    .compact_frame(self.bounds, self.last.as_ref(), bar)
            } else {
                self.capture.frame(
                    self.bounds,
                    self.mode == Mode::Screen,
                    self.last.as_ref(),
                    &self.visible,
                    bar,
                )
            };
            let f = match frame {
                Ok(f) => f,
                Err(e) => {
                    self.fail(&e);
                    return;
                }
            };
            let first = self.hash.is_empty();
            let identical = !first && self.last.as_ref().is_some_and(|old| Arc::ptr_eq(old, &f));
            let sig = if identical {
                Vec::new()
            } else if self.capture.dirty.is_empty() {
                f.signature()
            } else {
                f.update_signature(&self.hash, &self.capture.dirty)
            };
            let delta = sig.iter().zip(&self.hash).filter(|(a, b)| a != b).count();
            let moved = first
                || delta > 0
                || !identical && self.last.as_ref().is_some_and(|old| !old.same_image(&f));
            let lost = !identical
                && self.visible.iter().any(|l| {
                    !self
                        .last
                        .as_ref()
                        .is_some_and(|old| old.matches_line(&f, l))
                });
            let previous = self.last.replace(f.clone());
            let immediate = local
                && (moved || lost)
                && (immediate_scan(
                    pixels,
                    first,
                    self.dirty,
                    self.changed_since.elapsed(),
                    self.last_scan.elapsed(),
                ) || follow_cheap_scan(
                    pixels,
                    self.dirty,
                    self.scan_cost,
                    self.last_scan.elapsed(),
                ));
            if moved || lost {
                if let Some(prev) = previous {
                    prev.track_hint(&f, &mut self.visible, self.capture.shift);
                }
                if first || !self.dirty {
                    self.changed_since = Instant::now();
                }
                if first || delta > sig.len() / 12 {
                    self.still = Instant::now();
                    // Chromium can publish stale element positions for the first
                    // frame after a scroll. Check once more even on a static tab.
                    if !first && delta > sig.len() / 5 {
                        self.verify_scroll = crate::web::browser()
                            .map(|_| Instant::now() + Duration::from_millis(780));
                    }
                }
                if !self.dirty {
                    self.still = Instant::now()
                }
                self.dirty = true;
                if self.busy
                    && !first
                    && delta > sig.len() / 5
                    && self.started
                    && self.refresh != Refresh::Continuous
                    // A continuously animating panel must not cancel every
                    // refresh. Incoming log rows are verified against live pixels.
                    && !self.visible.iter().any(|l|l.cell.is_some_and(|c|c.log.is_some()))
                    && self.last_scan.elapsed() > Duration::from_millis(230)
                {
                    self.worker.interrupt();
                    self.busy = false;
                }
                self.hash = sig;
                self.overlay();
            }
            if !self.busy && self.verify_scroll.is_some_and(|at| Instant::now() >= at) {
                self.verify_scroll = None;
                if !self.dirty && crate::web::browser().is_some() {
                    self.dirty = true;
                    self.changed_since = Instant::now();
                }
            }
            if !self.busy && self.dirty {
                let quiet = self.still.elapsed();
                let since_scan = self.started.then(|| self.last_scan.elapsed());
                let refresh = refresh_due(
                    quiet,
                    self.changed_since.elapsed(),
                    since_scan,
                    self.verify_scroll.is_some(),
                )
                .or_else(|| {
                    (local
                        && self.verify_scroll.is_none()
                        && (immediate || !moved && !lost && stable_local_scan(quiet, since_scan))
                        && crate::web::browser().is_none())
                    .then_some(Refresh::Settled)
                });
                if let Some(refresh) = refresh {
                    self.submit(Work::Screen(f));
                    self.refresh = refresh;
                }
            }
        }
        self.receive_results();
    }
    unsafe fn receive_results(&mut self) {
        while let Ok((id, msg)) = self.worker.rx.try_recv() {
            if self.worker.epoch.load(std::sync::atomic::Ordering::Acquire) != id {
                continue;
            }
            match msg {
                Message::Status(s) => {
                    self.say(s);
                    if let Some(f) = &self.form {
                        if f.page != Page::Read {
                            f.set(30, s)
                        }
                    }
                }
                Message::Text(s) => {
                    if let Some(f) = &self.form {
                        if f.page == Page::Manual {
                            update_output(f.item(74), &s, None);
                        }
                    }
                }
                Message::Lines(v) => {
                    if let Some(sample) = &self.sample {
                        self.log_history.remember(sample, &v);
                    }
                    self.lines = v;
                    if self.form.as_ref().is_some_and(|f| f.page == Page::Read) {
                        let before = reading_rows(&self.visible);
                        self.update_visible();
                        let after = reading_rows(&self.visible);
                        let Some(f) = &self.form else { continue };
                        for id in [73, 74] {
                            update_output(
                                f.item(id),
                                &reader_text(&after, id, PARAGRAPH),
                                Some((&before, &after, id)),
                            );
                        }
                    } else {
                        self.overlay();
                    }
                }
                Message::Done(result) => {
                    self.busy = false;
                    self.form_standby();
                    self.retry = result.is_err();
                    if !self.retry && matches!(self.mode, Mode::Screen | Mode::Window(_)) {
                        self.scan_cost = self.last_scan.elapsed();
                    }
                    if matches!(self.mode, Mode::Screen | Mode::Window(_))
                        && !self.dirty
                        && self.form.is_none()
                    {
                        self.overlay();
                    }
                    let s = result.unwrap_or_else(|reason| reason);
                    // A first run with no output must leave the full error visible.
                    // A focus switch or an incomplete translation can recover in place.
                    if self.retry
                        && !self.started
                        && self.visible.is_empty()
                        && self.form.is_none()
                        && matches!(self.mode, Mode::Screen | Mode::Window(_))
                        && s != "请切回网页。"
                    {
                        self.fail(&s);
                        return;
                    }
                    self.started = true;
                    if let Some(f) = &self.form {
                        if f.page != Page::Read {
                            f.set(30, &s)
                        }
                    }
                    self.say(&s);
                }
            }
        }
    }
    unsafe fn settings(&mut self, page: Page) {
        if page != Page::Read {
            self.background = false;
            self.stop(false);
            KillTimer(self.home, STANDBY);
            SetTimer(self.home, 1, 55, None);
        }
        let mut rows = vec![];
        if page == Page::Read {
            if self.visible.is_empty() {
                self.say("还没有译文");
                return;
            }
            self.dirty = true;
            ShowWindow(self.cover, SW_HIDE);
            ShowWindow(self.bar, SW_HIDE);
            rows = reading_rows(&self.visible);
        }
        self.form = Some(Form::open(
            page,
            &self.cfg,
            &reader_text(&rows, 73, PARAGRAPH),
            &reader_text(&rows, 74, PARAGRAPH),
        ));
        self.form_standby();
    }
    unsafe fn close_form(&mut self) {
        KillTimer(self.home, PREPARE_MANUAL);
        if !self.form.as_ref().is_some_and(|f| f.page == Page::Read) {
            self.worker.interrupt();
            self.busy = false;
        }
        self.form = None;
        if matches!(self.mode, Mode::Screen | Mode::Region | Mode::Window(_)) {
            if !self.place_bar() {
                return;
            }
            if self.mode == Mode::Region {
                self.overlay()
            } else {
                self.hash.clear();
            }
        } else {
            self.schedule_standby();
            show(self.home)
        }
    }
    unsafe fn form_event(&mut self, id: i32, event: u32) {
        let Some(f) = &self.form else { return };
        if id == 22 && event == EN_CHANGE && f.page == Page::Settings {
            f.set(24, "");
            self.worker.interrupt();
            self.busy = false;
            f.set(30, "请核对地址。需要密钥时，请重新填写。");
            return;
        }
        if id == 20 && event == CBN_SELCHANGE {
            f.remote();
            return;
        }
        if id == 73 && event == EN_CHANGE && f.page == Page::Manual {
            self.form_standby();
            // Clear a previous translation immediately, once per edit.
            // Avoid resetting two Win32 controls on every further keystroke.
            if self.busy {
                self.worker.interrupt();
                self.busy = false;
            }
            let output = f.item(74);
            if GetWindowTextLengthW(output) > 0 {
                caption(output, "");
            }
            let prompt = if !self.cfg.local() {
                "按翻译后发送到联网服务。"
            } else {
                "输入完成后点翻译。"
            };
            if f.get(30) != prompt {
                f.set(30, prompt);
            }
            // Debounce typing without reading or translating the edit buffer.
            if prepare_during_edit(&self.cfg, GetWindowTextLengthW(f.item(73))) {
                SetTimer(self.home, PREPARE_MANUAL, 120, None);
            } else {
                KillTimer(self.home, PREPARE_MANUAL);
            }
            return;
        }
        if event != 0 {
            return;
        }
        match id {
            40 if f.page == Page::Keys => {
                let cfg = f.config(&self.cfg);
                for i in 0..5 {
                    if let Err(e) = hotkeys::validate(&cfg.keys, i) {
                        f.set(30, &e);
                        return;
                    }
                }
                if let Err(e) = set_keys(self.home, &cfg.keys).and_then(|_| cfg.save_keys()) {
                    let _ = set_keys(self.home, &self.cfg.keys);
                    f.set(30, &e);
                    return;
                }
                self.cfg.keys = cfg.keys;
                self.close_form();
                self.say("快捷键已保存并生效。");
            }
            40 | 42 => {
                let mut cfg = f.config(&self.cfg);
                if cfg.mode == Profile::Gguf && !crate::engine::valid_gguf(&cfg.gguf) {
                    f.set(30, "请只填 .gguf 文件名，不要填目录。");
                    return;
                }
                if !cfg.local() {
                    if let Err(s) = crate::engine::Server::remote(&cfg) {
                        f.set(30, &s);
                        return;
                    }
                }
                if let Err(e) = cfg.save() {
                    f.set(30, &e);
                    return;
                }
                self.cfg = cfg;
                self.close_form();
                self.say("设置已保存。");
                if id == 42 {
                    self.settings(Page::Keys)
                }
            }
            41 => self.submit(Work::Check),
            43 => {
                f.recording.set(None);
                *f.shortcuts.borrow_mut() = DEFAULT.map(str::to_owned);
                f.refresh_keys();
                f.set(30, "已恢复默认按键，点“保存”生效。");
            }
            44 => {
                copy_text(f.hw, &f.get(74));
                f.set(30, "已复制中文。");
            }
            45 => {
                if f.page == Page::Read {
                    self.close_form()
                } else {
                    KillTimer(self.home, PREPARE_MANUAL);
                    let s = f.get(73);
                    self.submit(Work::Typed(s))
                }
            }
            50..=54 if f.page == Page::Keys => {
                let i = (id - 50) as usize;
                f.recording.set(Some(i));
                SetFocus(f.item(id));
                f.refresh_keys();
                f.set(
                    30,
                    &format!("为“{}”按下新键。按 Esc 取消。", hotkeys::ACTIONS[i]),
                );
            }
            60..=64 if f.page == Page::Keys => {
                f.recording.set(None);
                f.shortcuts.borrow_mut()[(id - 60) as usize].clear();
                f.refresh_keys();
                f.set(30, "点“保存”生效。点击“已停用”可以重新设键。");
            }
            _ => {}
        }
    }
    unsafe fn action(&mut self, id: usize) {
        match id {
            1 | 6 => {
                if self.mode != Mode::Idle || self.deadline.is_some() {
                    self.stop(true)
                } else {
                    self.begin(1)
                }
            }
            2 | 3 => self.begin(id),
            4 => self.settings(Page::Manual),
            5 => self.settings(Page::Settings),
            15 => self.settings(Page::Keys),
            17 => match self.cfg.set_remote_view(!self.cfg.remote_view) {
                Ok(()) if self.cfg.remote_view => {
                    self.say("已开启远程显示。远程桌面和录屏可看到译文。")
                }
                Ok(()) => self.say("已关闭远程显示。"),
                Err(e) => self.say(&e),
            },
            7 => {
                let i = menu(
                    self.home,
                    &[
                        (2, "只翻一块"),
                        (3, "只翻一个窗口"),
                        (4, "输入文字"),
                        (15, "快捷键"),
                        (5, "设置"),
                        (13, "退出启元翻译"),
                    ],
                );
                if i != 0 {
                    self.action(i)
                }
            }
            8 => self.stop(true),
            9 => {
                self.original = !self.original;
                self.overlay();
                redraw(self.bar);
            }
            10 => self.settings(Page::Read),
            11 => {
                if let Some(f) = self.last.clone() {
                    self.submit(Work::Screen(f));
                }
            }
            12 => self.begin_pick(),
            13 => {
                self.stop(false);
                self.tray(NIM_DELETE);
                PostQuitMessage(0);
            }
            14 => {
                let t = reader_text(&reading_rows(&self.visible), 74, "\r\n");
                if !t.is_empty() {
                    copy_text(self.bar, &t);
                    self.say("已复制中文");
                }
            }
            _ => {}
        }
    }
}

impl App {
    unsafe fn draw(&mut self, hw: HWND, canvas: &Canvas) {
        let c = canvas;
        let (w, h) = (c.w, c.h);
        if hw == self.home {
            self.buttons = c.home(&self.cfg, self.mode != Mode::Idle, &self.status, self.hot);
        } else if hw == self.cover {
            if self.mode == Mode::Region {
                if let Some(f) = &self.last {
                    c.draw_image(f);
                    if !self.original {
                        c.labels(&self.visible)
                    }
                }
            } else {
                c.overlay(&self.visible);
            }
        } else if hw == self.picker {
            if let Some(f) = &self.snap {
                c.draw_image(f)
            }
            if self.drag.is_some() {
                let (x, y, r, b) = self.selection();
                for i in 0..3 {
                    c.fill((x, y + i, r, 1), 0x7ea01c);
                    c.fill((x, y + b - i, r, 1), 0x7ea01c);
                    c.fill((x + i, y, 1, b), 0x7ea01c);
                    c.fill((x + r - i, y, 1, b), 0x7ea01c);
                }
            } else {
                let tip = ((w - 425) / 2, 17, 425, 48);
                c.round(tip, 20, DARK, DARK);
                c.text(
                    tip,
                    "按住鼠标拖出方框，松开翻译。按 Esc 取消。",
                    17,
                    WHITE,
                    true,
                    true,
                );
            }
        } else if hw == self.bar {
            c.fill((0, 0, w, h), DARK);
            let width = (w as f32 / c.scale) as i32;
            self.bar_buttons.clear();
            let mut right = width - 6;
            let mut actions = vec![
                (
                    8,
                    if self.mode == Mode::Region {
                        "关闭"
                    } else {
                        "停止翻译"
                    },
                    95,
                ),
                (
                    9,
                    if self.original {
                        "看中文"
                    } else {
                        "看原文"
                    },
                    78,
                ),
                (10, "看全文", 78),
            ];
            if self.mode == Mode::Region {
                actions.push((12, "重选", 58));
                actions.push((14, "复制", 58));
            }
            if self.retry {
                actions.push((11, "重试", 61));
            }
            for (id, name, len) in actions {
                let r = (right - len, 6, len, 40);
                let fill = if self.hot == id {
                    0xe4f3bb
                } else if id == 8 {
                    0xd4ec90
                } else {
                    WHITE
                };
                c.round(r, 11, fill, fill);
                c.text(r, name, 16, DARK, id == 8, true);
                self.bar_buttons
                    .push((id, (c.n(r.0), c.n(r.1), c.n(len), c.n(40))));
                right -= len + 5;
            }
            let msg = if self.original {
                "正在看原文".into()
            } else if self.retry {
                self.status.clone()
            } else if self.deadline.is_some() || (!self.started && !self.busy) {
                "正在识别屏幕…".into()
            } else if self.busy {
                if self.lines.is_empty() {
                    self.status.clone()
                } else {
                    format!("已显示 {} 段，翻译中…", self.visible.len())
                }
            } else if self.status == "已复制中文" {
                "已复制".into()
            } else if self.visible.is_empty() {
                "未发现外文，请切换页面".into()
            } else {
                format!("已显示 {} 段译文", self.visible.len())
            };
            c.text(
                (4, 6, right - 7, 40),
                &format!("⠿  {msg}"),
                15,
                WHITE,
                false,
                true,
            );
        } else {
            c.fill((0, 0, w, h), GREY)
        }
    }
    fn hit(&self, hw: HWND, p: POINT) -> usize {
        let list = if hw == self.bar {
            &self.bar_buttons
        } else {
            &self.buttons
        };
        list.iter()
            .find(|(_, r)| inside(*r, p.x, p.y))
            .map(|(id, _)| *id)
            .unwrap_or(0)
    }
    unsafe fn process(&mut self, hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let pt = POINT {
            x: lp as i16 as i32,
            y: (lp >> 16) as i16 as i32,
        };
        let in_form = self.form.as_ref().is_some_and(|f| f.hw == hw);
        if hw == self.home && msg != 0 && msg == self.taskbar_created {
            // Explorer dropped all tray icons. Keep a visible way back on failure.
            if !self.tray(NIM_ADD)
                && !self.tray(NIM_MODIFY)
                && self.background
                && self.mode == Mode::Idle
                && self.deadline.is_none()
            {
                self.open_home();
            }
            return Some(0);
        }
        match msg {
            WM_ERASEBKGND => return Some(1),
            WM_PAINT => {
                let mut ps = zeroed();
                let base = BeginPaint(hw, &mut ps);
                let (_, _, w, h) = area(hw);
                if w > 0 && h > 0 {
                    let dpi = GetDpiForWindow(hw) as f32 / 96.0;
                    let scale = if hw == self.home || hw == self.bar {
                        dpi
                    } else {
                        1.
                    };
                    let mut slot = if hw == self.home {
                        self.home_buf.take()
                    } else if hw == self.bar {
                        self.bar_buf.take()
                    } else if hw == self.cover {
                        self.cover_buf.take()
                    } else if hw == self.picker {
                        self.picker_buf.take()
                    } else {
                        None
                    };
                    let c = Canvas::reuse(&mut slot, base, w, h, scale);
                    if hw == self.cover {
                        c.set_dpi(dpi);
                    }
                    self.draw(hw, c);
                    let rx = ps.rcPaint.left.clamp(0, w);
                    let ry = ps.rcPaint.top.clamp(0, h);
                    let rw = ps.rcPaint.right.clamp(rx, w) - rx;
                    let rh = ps.rcPaint.bottom.clamp(ry, h) - ry;
                    if rw > 0 && rh > 0 {
                        BitBlt(base, rx, ry, rw, rh, c.dc, rx, ry, SRCCOPY);
                    }
                    if hw == self.home {
                        self.home_buf = slot;
                    } else if hw == self.bar {
                        self.bar_buf = slot;
                    } else if hw == self.cover {
                        self.cover_buf = slot;
                    } else if hw == self.picker {
                        self.picker_buf = slot;
                    }
                }
                EndPaint(hw, &ps);
            }
            WM_GETMINMAXINFO if hw == self.home || in_form => {
                let info = &mut *(lp as *mut MINMAXINFO);
                let scale = GetDpiForWindow(hw) as f32 / 96.;
                info.ptMinTrackSize = POINT {
                    x: (464. * scale) as i32,
                    y: (430. * scale) as i32,
                };
            }
            WM_DPICHANGED if hw == self.home || in_form => {
                let r = *(lp as *const RECT);
                SetWindowPos(
                    hw,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if let Some(f) = self.form.as_mut().filter(|f| f.hw == hw) {
                    f.reader_dpi((wp & 0xffff) as u32);
                }
                redraw(hw);
            }
            WM_SIZE => {
                if let Some(f) = self.form.as_ref().filter(|f| f.hw == hw) {
                    f.layout()
                }
                redraw(hw);
            }
            WM_TIMER if hw == self.home && wp == PREPARE_MANUAL => {
                KillTimer(self.home, PREPARE_MANUAL);
                if !self.busy
                    && self.form.as_ref().is_some_and(|f| {
                        f.page == Page::Manual
                            && prepare_during_edit(&self.cfg, GetWindowTextLengthW(f.item(73)))
                    })
                {
                    self.worker.prepare_manual(&self.cfg);
                    self.form_standby();
                }
            }
            WM_TIMER if hw == self.home && wp == STANDBY => {
                KillTimer(self.home, STANDBY);
                if self.mode == Mode::Idle
                    && self.deadline.is_none()
                    && !self.busy
                    && (self.form.is_none() || self.cfg.compact())
                {
                    self.worker.standby();
                }
            }
            WM_TIMER if hw == self.home && wp == 1 => self.poll(),
            TRANSLATION_READY if hw == self.home => self.receive_results(),
            WM_COMMAND if in_form => self.form_event((wp & 65535) as i32, (wp >> 16) as u32),
            WM_HOTKEY => {
                let id = wp as i32 - BASE;
                if let Some(f) = self.form.as_ref().filter(|f| f.page == Page::Keys) {
                    f.record((lp >> 16) as u16, lp as u32 & 15);
                    return Some(0);
                }
                if self.form.as_ref().is_some_and(|f| f.page != Page::Read) {
                    return Some(0);
                }
                if !(0..5).contains(&id)
                    || hotkeys::parse(&self.cfg.keys[id as usize])
                        != Some(((lp as u32 & 15) | MOD_NOREPEAT, (lp as u32) >> 16))
                {
                    return Some(0);
                }
                match id {
                    0 => self.action(6),
                    1 => self.action(2),
                    2 => {
                        if matches!(self.mode,Mode::Window(h) if h==GetForegroundWindow()) {
                            self.stop(false)
                        } else {
                            self.begin(3)
                        }
                    }
                    3 if self.mode != Mode::Idle => self.action(9),
                    4 if self.form.is_none() && self.mode != Mode::Idle => self.action(10),
                    _ => {}
                }
            }
            WM_KEYDOWN => {
                if wp == VK_ESCAPE as usize {
                    if in_form {
                        self.close_form()
                    } else {
                        self.stop(true)
                    }
                }
                if hw == self.home && wp == VK_K as usize && hotkeys::modifiers() == MOD_CONTROL {
                    self.action(15);
                    return Some(0);
                }
                if hw == self.home && (wp == VK_RETURN as usize || wp == VK_SPACE as usize) {
                    self.action(6)
                }
            }
            WM_LBUTTONDOWN if hw == self.picker => {
                self.drag = Some(pt);
                self.cursor = pt;
                SetCapture(hw);
                redraw(hw);
            }
            WM_LBUTTONUP if hw == self.picker => {
                self.cursor = pt;
                ReleaseCapture();
                self.picked();
            }
            WM_RBUTTONUP if hw == self.picker => self.stop(true),
            WM_MOUSEMOVE if hw == self.picker => {
                self.cursor = pt;
                SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
                if self.drag.is_some() {
                    redraw(hw)
                }
            }
            WM_LBUTTONDOWN if hw == self.bar || hw == self.home => {
                let id = self.hit(hw, pt);
                if id != 0 {
                    self.hot = 0;
                    self.action(id)
                } else if hw == self.bar {
                    self.bar_drag = Some(pt);
                    SetCapture(hw);
                }
            }
            WM_MOUSEMOVE if hw == self.bar || hw == self.home => {
                if let Some(p) = self.bar_drag.filter(|_| hw == self.bar) {
                    let mut cursor = zeroed();
                    GetCursorPos(&mut cursor);
                    self.bar_pos = Some((cursor.x - p.x, cursor.y - p.y));
                    self.place_bar();
                } else {
                    let hot = self.hit(hw, pt);
                    if hot != 0 {
                        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    }
                    if hot != self.hot {
                        self.hot = hot;
                        redraw(hw);
                    }
                }
            }
            WM_LBUTTONUP if hw == self.bar => {
                self.bar_drag = None;
                ReleaseCapture();
            }
            WM_CLOSE if in_form => self.close_form(),
            WM_CLOSE if hw == self.home => self.hide_home(),
            WM_CLOSE => self.stop(true),
            TRAY if lp as u32 == WM_LBUTTONUP => self.open_home(),
            TRAY if lp as u32 == WM_RBUTTONUP => {
                let id = menu(
                    self.home,
                    &[
                        (16, "打开启元翻译"),
                        (1, "开始或停止翻译"),
                        (2, "只翻一块"),
                        (15, "快捷键"),
                        (5, "设置"),
                        (13, "退出启元翻译"),
                    ],
                );
                if id == 16 {
                    self.open_home()
                } else if id != 0 {
                    self.action(id)
                }
            }
            WAKE => self.open_home(),
            WM_DISPLAYCHANGE if hw == self.home => {
                if self.mode != Mode::Idle || self.deadline.is_some() {
                    self.stop(true)
                }
            }
            _ => return None,
        }
        Some(0)
    }
}
unsafe extern "system" fn proc_fn(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let result = APP.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.as_mut().and_then(|a| a.process(hw, msg, wp, lp)))
    });
    result.unwrap_or_else(|| DefWindowProcW(hw, msg, wp, lp))
}
pub unsafe fn run(root: &Path, preview: Option<&Path>) -> Result<()> {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let name = wide(CLASS);
    let mutex_name = wide(if preview.is_some() {
        r"Local\OneKeyRustPreview"
    } else {
        r"Local\OneKeyRustHome"
    });
    let mutex = CreateMutexW(null(), 0, mutex_name.as_ptr());
    if mutex.is_null() {
        return Err("无法初始化启元翻译，请重新打开。".into());
    }
    if GetLastError() == ERROR_ALREADY_EXISTS {
        CloseHandle(mutex);
        if preview.is_some() {
            return Err("界面检查正在运行。".into());
        }
        // During a quick double launch the mutex can precede the first window.
        for _ in 0..25 {
            let other = FindWindowW(name.as_ptr(), wide(crate::APP_NAME).as_ptr());
            if !other.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(other, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                if SendMessageTimeoutW(
                    other,
                    WAKE,
                    0,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    2500,
                    null_mut(),
                ) != 0
                {
                    return Ok(());
                }
                return Err("启元翻译已在运行，但没有响应。请先退出旧窗口再打开。".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return Err("启元翻译正在启动或退出，请稍后再打开。".into());
    }
    let mut icon = LoadImageW(
        null_mut(),
        wide(&root.join("icon.ico").to_string_lossy()).as_ptr(),
        IMAGE_ICON,
        32,
        32,
        LR_LOADFROMFILE,
    );
    if icon.is_null() {
        icon = LoadIconW(null_mut(), IDI_APPLICATION);
    }
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(proc_fn),
        hInstance: GetModuleHandleW(null()),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hIcon: icon,
        lpszClassName: name.as_ptr(),
        ..zeroed()
    };
    if RegisterClassW(&wc) == 0 {
        return Err("创建窗口失败".into());
    }
    if let Some(folder) = preview {
        Form::check_profiles()?;
        let dc = GetDC(null_mut());
        for (w, h) in [(1010, 630), (466, 410), (1300, 820)] {
            let c = Canvas::new(dc, w, h, 1.);
            let buttons = c.home(&Config::default(), false, "不用联网，点一下就能翻译。", 0);
            if !buttons.iter().any(|(id, _)| *id == 15) {
                return Err("未找到快捷键入口".into());
            }
            if !buttons.iter().any(|(id, _)| *id == 6) {
                return Err("未找到翻译按钮".into());
            }
            if !buttons.iter().any(|(id, _)| *id == 17) {
                return Err("未找到远程显示开关".into());
            }
            c.save(&folder.join(format!("home-{w}.png")))?;
            let remote = Config {
                remote_view: true,
                ..Config::default()
            };
            c.home(&remote, false, REMOTE_HINT, 0);
            c.save(&folder.join(format!("remote-{w}.png")))?;
        }
        let mut app = App::new(root, icon, true);
        let check_window = Canvas::new(dc, 1010, 630, 1.);
        app.draw(app.home, &check_window);
        if app.hit(app.home, POINT { x: 600, y: 335 }) != 6 {
            return Err("开始翻译按钮无效".into());
        }
        if app.hit(app.home, POINT { x: 168, y: 571 }) != 13 {
            return Err("退出按钮无效".into());
        }
        // Exercise the same messages as a registered key without reading the desktop.
        app.background = true;
        let (mods, vk) = hotkeys::parse(&app.cfg.keys[0]).ok_or("默认快捷键无效")?;
        let key = ((vk << 16) | (mods & 15)) as LPARAM;
        app.process(app.home, WM_HOTKEY, BASE as usize, key);
        if app.deadline.is_none() {
            return Err("后台快捷键启动失败".into());
        }
        app.process(app.home, WM_HOTKEY, BASE as usize, key);
        if app.deadline.is_some() || !app.background || IsWindowVisible(app.home) != 0 {
            return Err("后台停止后窗口意外弹出".into());
        }
        app.background = false;
        app.process(app.home, WM_LBUTTONDOWN, 0, 600 + 335 * 65536);
        if app.deadline.is_none() {
            return Err("点击开始翻译未生效".into());
        }
        app.stop(false);
        let affinity = SetWindowDisplayAffinity(app.cover, WDA_EXCLUDEFROMCAPTURE) != 0;
        let frame = Arc::new(Frame::png(&root.join("sample.png"))?);
        let (.., w, h) = frame.area;
        let task = Task {
            id: app.worker.interrupt(),
            work: Work::Screen(frame.clone()),
            config: app.cfg.clone(),
        };
        let id = task.id;
        app.worker.submit(task)?;
        let mut stages = 0;
        loop {
            let (which, msg) = app
                .worker
                .rx
                .recv_timeout(Duration::from_secs(80))
                .map_err(|_| "等待结果超时")?;
            if which != id {
                continue;
            }
            match msg {
                Message::Lines(lines) => {
                    app.visible = lines;
                    stages += 1
                }
                Message::Done(result) => {
                    result?;
                    break;
                }
                _ => {}
            }
        }
        if app.visible.is_empty() {
            return Err("没有收到译文".into());
        }
        let screen = Canvas::new(dc, w, h, 1.);
        screen.draw_image(&frame);
        let layer = Canvas::new(dc, w, h, 1.);
        layer.overlay(&app.visible);
        let mut drawn = 0;
        for b in &app.visible {
            let (x, y, _, _) = b.rect;
            if GetPixel(layer.dc, x, y) != paint::CLEAR {
                drawn += 1;
            }
        }
        if drawn == 0 {
            return Err("译文层为空".into());
        }
        screen.labels(&app.visible);
        screen.save(&folder.join("read.png"))?;
        let bar = Canvas::new(dc, 476, 53, 1.);
        app.mode = Mode::Screen;
        app.lines = app.visible.clone();
        app.started = true;
        app.draw(app.bar, &bar);
        bar.save(&folder.join("bar.png"))?;
        if app.hit(app.bar, POINT { x: 425, y: 20 }) != 8 {
            return Err("停止按钮无效".into());
        }
        let mut log = format!("affinity={affinity}, updates={stages}, visible={drawn}\n");
        for line in &app.visible {
            log += &format!("{} → {}\n", line.text, line.translated)
        }
        app.stop(false);
        if app.mode != Mode::Idle || app.busy || !app.visible.is_empty() {
            return Err("停止操作失败".into());
        }
        log += "background shortcut toggle and exit hit test passed\nstart, overlay and stop checks passed\n";
        std::fs::write(folder.join("check.txt"), log).map_err(|e| e.to_string())?;
        ReleaseDC(null_mut(), dc);
        CloseHandle(mutex);
        return Ok(());
    }
    let app = App::new(root, icon, false);
    let home = app.home;
    if home.is_null() || app.bar.is_null() || app.cover.is_null() {
        return Err("无法启动显示窗口。".into());
    }
    APP.with(|s| *s.borrow_mut() = Some(app));
    reopen(home);
    let mut msg = zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        let form = APP.with(|s| {
            s.borrow()
                .as_ref()
                .and_then(|a| a.form.as_ref().map(|f| (f.hw, f.page)))
        });
        if let Some((hw, page)) = form {
            if page == Page::Keys && matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                let recorded = APP.with(|a| {
                    a.borrow()
                        .as_ref()
                        .and_then(|app| app.form.as_ref())
                        .is_some_and(|f| f.record(msg.wParam as u16, hotkeys::modifiers()))
                });
                if recorded {
                    continue;
                }
            }
            if msg.message == WM_KEYDOWN {
                if msg.wParam == VK_ESCAPE as usize {
                    PostMessageW(hw, WM_CLOSE, 0, 0);
                    continue;
                }
                if page == Page::Manual
                    && msg.wParam == VK_RETURN as usize
                    && GetKeyState(VK_CONTROL as i32) < 0
                {
                    PostMessageW(hw, WM_COMMAND, 45, 0);
                    continue;
                }
            }
            if IsDialogMessageW(hw, &msg) != 0 {
                continue;
            }
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    APP.with(|s| {
        s.borrow_mut().take();
    });
    CloseHandle(mutex);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn reader_row(y: i32, text: &str, translated: &str) -> Line {
        Line {
            rect: (10, y, 120, 16),
            text: text.into(),
            translated: translated.into(),
            cell: None,
            color: 0,
            height: 16,
        }
    }

    #[test]
    fn reader_and_copy_order_reused_rows_without_reordering_overlay() {
        let visible = [
            reader_row(500, "Footer", "页脚"),
            reader_row(50, "Title", "标题"),
            reader_row(130, "Body", "正文"),
        ];
        let rows = reading_rows(&visible);
        assert_eq!(
            reader_text(&rows, 73, PARAGRAPH),
            "Title\r\n\r\nBody\r\n\r\nFooter"
        );
        assert_eq!(reader_text(&rows, 74, "\r\n"), "标题\r\n正文\r\n页脚");
        assert_eq!(visible[0].text, "Footer");
    }

    #[test]
    fn manual_offsets_follow_changed_lines_and_respect_utf16_boundaries() {
        let old: Vec<_> = "first\r\n\r\nabc😀保留".encode_utf16().collect();
        let new: Vec<_> = "首行\r\n\r\n较长的译文😀保留".encode_utf16().collect();
        assert_eq!(
            remap_offset(&old, &new, old.len() - 4, None, false),
            Some(new.len() - 4)
        );
        assert_eq!(remap_offset(&old, &new, 7, None, false), Some(4));
        let emoji: Vec<_> = "😀".encode_utf16().collect();
        assert_eq!(remap_offset(&old, &emoji, 1, None, false), Some(0));
    }

    #[test]
    fn reader_selection_excludes_a_late_paragraph_at_its_end() {
        let before = [reader_row(10, "A", "甲😀"), reader_row(50, "C", "丙")];
        let mut after = before.to_vec();
        after.insert(1, reader_row(30, "B", "乙"));
        after.insert(0, reader_row(-10, "Heading", "标题"));
        let old: Vec<_> = reader_text(&before, 74, PARAGRAPH).encode_utf16().collect();
        let new: Vec<_> = reader_text(&after, 74, PARAGRAPH).encode_utf16().collect();
        let rows = Some((&before[..], &after[..], 74));
        let boundary = old.len() - 1;
        let start = remap_offset(&old, &new, 0, rows, false).unwrap();
        let end = remap_offset(&old, &new, boundary, rows, true).unwrap();
        assert_eq!(&new[start..end], &old[..boundary]);
        assert_eq!(new[end], '乙' as u16);
        // The caret and scroll anchor still follow the beginning of C.
        assert_eq!(
            remap_offset(&old, &new, boundary, rows, false),
            Some(new.len() - 1)
        );
    }

    #[test]
    fn hidden_edit_preserves_reader_scroll_and_the_selected_duplicate() {
        use windows_sys::Win32::UI::Controls::EM_GETLINECOUNT;
        let before: Vec<_> = (1..=40)
            .map(|i| {
                if matches!(i, 6 | 18) {
                    reader_row(i * 20, "Repeat", "😀重复")
                } else {
                    reader_row(i * 20, &format!("Item {i}"), &format!("第{i}项"))
                }
            })
            .collect();
        let mut after = before.clone();
        after.insert(0, reader_row(0, "Start", "开头"));
        after.insert(17, reader_row(330, "More", "补译"));
        let old = reader_text(&before, 74, PARAGRAPH);
        let new = reader_text(&after, 74, PARAGRAPH);
        let selection = |s: &str| {
            let start = s[..s.rfind("😀重复").unwrap()].encode_utf16().count();
            (start, start + 4)
        };
        unsafe {
            // Reuse the reader's normal child EDIT and font. Its parent stays hidden.
            let parent = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                340,
                120,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!parent.is_null());
            let mut form = Form {
                hw: parent,
                page: Page::Read,
                recording: Cell::new(None),
                shortcuts: RefCell::new(DEFAULT.map(str::to_owned)),
                font: paint::font(18, false),
                scale: 1.,
            };
            assert_eq!(IsWindowVisible(parent), 0);
            form.edit(
                74,
                "",
                (0, 0, 320, 96),
                ES_MULTILINE | ES_WANTRETURN | ES_READONLY | ES_AUTOVSCROLL | WS_VSCROLL as i32,
            );
            let ed = form.item(74);
            assert!(!ed.is_null());
            assert_eq!(IsWindowVisible(ed), 0);
            caption(ed, &old);
            assert_eq!(value(ed), old);
            assert_eq!(SendMessageW(ed, EM_GETLINECOUNT, 0, 0), 79);
            let (a, b) = selection(&old);
            SendMessageW(ed, EM_SETSEL, a, b as isize);
            assert_eq!(edit_selection(ed), (a, b));
            SendMessageW(
                ed,
                EM_LINESCROLL,
                0,
                24 - SendMessageW(ed, EM_GETFIRSTVISIBLELINE, 0, 0),
            );
            assert_eq!(SendMessageW(ed, EM_GETFIRSTVISIBLELINE, 0, 0), 24);
            update_output(ed, &new, Some((&before, &after, 74)));
            assert_eq!(value(ed), new);
            assert_eq!(SendMessageW(ed, EM_GETLINECOUNT, 0, 0), 83);
            assert_eq!(edit_selection(ed), selection(&new));
            assert_eq!(SendMessageW(ed, EM_GETFIRSTVISIBLELINE, 0, 0), 26);
            caption(ed, "abc\r\nhello");
            SendMessageW(ed, EM_SETSEL, 5, 10);
            update_output(ed, "第一行\r\n你好", None);
            let (a, b) = edit_selection(ed);
            assert_eq!(a, b);
            MoveWindow(parent, 0, 0, 1100, 880, 0);
            let old_font = form.font;
            form.reader_dpi(144);
            assert_eq!(form.scale, 1.5);
            assert_ne!(old_font, form.font);
            assert_eq!(SendMessageW(ed, WM_GETFONT, 0, 0) as HFONT, form.font);
            let wide = area(ed).2;
            form.reader_dpi(192);
            assert_eq!(form.scale, 2.);
            assert!(area(ed).2 > wide);
            assert_eq!(value(ed), "第一行\r\n你好");
            assert_eq!(IsWindowVisible(ed), 0);
        }
    }

    #[test]
    fn only_compact_can_warm_up_without_the_text() {
        let mut cfg = Config::default();
        assert!(!prepare_during_edit(&cfg, 5));
        assert!(prepare_during_edit(&cfg, 32));
        assert!(!prepare_during_edit(&cfg, 16_001));
        cfg.lang = 2;
        cfg.mode = Profile::Compact;
        assert!(prepare_during_edit(&cfg, 9));
        for mode in [Profile::Chat, Profile::Translation, Profile::Gguf] {
            cfg.mode = mode;
            assert!(!prepare_during_edit(&cfg, 120));
        }
        cfg.mode = Profile::Compact;
        cfg.lang = 3;
        assert!(!prepare_during_edit(&cfg, 120));
    }
    #[test]
    fn a_quick_refresh_can_only_advance_one_small_idle_panel() {
        let ms = Duration::from_millis;
        assert!(follow_cheap_scan(400_000, false, ms(5), ms(28)));
        assert!(!follow_cheap_scan(400_000, false, ms(12), ms(28)));
        assert!(!follow_cheap_scan(800_000, false, ms(5), ms(28)));
        assert!(!follow_cheap_scan(400_000, true, ms(5), ms(28)));
        assert!(!follow_cheap_scan(400_000, false, ms(5), ms(23)));
    }
    #[test]
    fn first_frame_and_paced_window_changes_only() {
        let ms = Duration::from_millis;
        assert!(immediate_scan(600_000, true, true, ms(0), ms(0)));
        assert!(immediate_scan(3840 * 2160, true, false, ms(0), ms(0)));
        assert!(!immediate_scan(2_000_000, false, false, ms(500), ms(500)));
        assert!(!immediate_scan(600_000, false, true, ms(500), ms(500)));
        assert!(!immediate_scan(600_000, false, false, ms(35), ms(90)));
        assert!(!immediate_scan(600_000, false, false, ms(110), ms(70)));
        assert!(immediate_scan(600_000, false, false, ms(110), ms(75)));
    }
    #[test]
    fn confirmed_frames_do_not_rescan_every_tick() {
        let ms = Duration::from_millis;
        assert!(!stable_local_scan(ms(23), None));
        assert!(stable_local_scan(ms(24), None));
        assert!(!stable_local_scan(ms(40), Some(ms(59))));
        assert!(stable_local_scan(ms(40), Some(ms(60))));
    }
    #[test]
    fn a_refresh_can_finish_during_continuous_animation() {
        let ms = Duration::from_millis;
        assert_eq!(refresh_due(ms(0), ms(110), None, false), None);
        assert_eq!(
            refresh_due(ms(110), ms(110), None, false),
            Some(Refresh::Settled)
        );
        assert_eq!(refresh_due(ms(110), ms(110), None, true), None);
        assert_eq!(
            refresh_due(ms(0), ms(330), None, false),
            Some(Refresh::Continuous)
        );
        assert_eq!(
            refresh_due(ms(0), ms(600), Some(ms(600)), true),
            Some(Refresh::Continuous)
        );
        assert_eq!(refresh_due(ms(105), ms(220), Some(ms(220)), false), None);
    }
    #[test]
    fn automatic_window_bar_follows_only_a_display_change() {
        let display = |(x, _, w, _): Area| x + w / 2 >= 0;
        let left = (-1400, 50, 900, 600);
        let right = (100, 80, 1350, 900);
        assert!(bar_follows_window(left, right, false, display));
        assert!(bar_follows_window(right, left, false, display));
        assert!(!bar_follows_window(left, right, true, display));
        assert!(!bar_follows_window(
            left,
            (-700, 30, 1000, 680),
            false,
            display
        ));
        assert!(!bar_follows_window(right, right, false, display));
    }

    #[test]
    fn window_controls_stay_in_work_area_and_avoid_shortcuts() {
        assert_eq!(outside_window(100, 600, 53, 0, 800), Some(706));
        assert_eq!(outside_window(-800, 780, 53, -900, 0), Some(-859));
        assert_eq!(outside_window(0, 780, 53, 0, 800), None);
    }
    #[test]
    fn restores_windows_to_cursor_display() {
        let desktop = (-1600, 20, 1600, 860);
        assert_eq!(
            fit_to_work_area((600, 100, 1000, 600), desktop),
            (-1300, 150, 1000, 600)
        );
        assert_eq!(
            fit_to_work_area((-1200, 60, 680, 560), desktop),
            (-1200, 60, 680, 560)
        );
        assert_eq!(fit_to_work_area((0, -300, 1910, 1200), desktop), desktop);
    }
    #[test]
    fn shortcuts() {
        for k in DEFAULT {
            assert!(hotkeys::parse(k).is_some())
        }
        assert!(hotkeys::parse("Ctrl+Alt+V+W").is_none());
        assert!(hotkeys::parse("F8").is_some());
        assert!(hotkeys::parse("F25").is_none());
    }
}
