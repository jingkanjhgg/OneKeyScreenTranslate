//! Browser content only. No address bar, ValuePattern, clipboard or document-wide text.
use crate::translate;
use crate::vision::{Area, Frame, Line};
use std::{
    sync::{
        mpsc::{self, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};
use windows::{
    core::{Interface, VARIANT},
    Win32::{
        Foundation::{HWND, RECT},
        System::Com::*,
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
};

pub fn browser() -> Option<usize> {
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() {
            return None;
        }
        let mut name = [0u16; 128];
        let n = GetClassNameW(h, &mut name) as usize;
        let class = String::from_utf16_lossy(&name[..n]);
        if !matches!(
            class.as_str(),
            "Chrome_WidgetWin_1" | "MozillaWindowClass" | "ApplicationFrameWindow"
        ) {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        use windows::Win32::System::Threading::*;
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = [0u16; 1024];
        let mut size = path.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(path.as_mut_ptr()),
            &mut size,
        );
        let _ = windows::Win32::Foundation::CloseHandle(process);
        ok.ok()?;
        let exe = String::from_utf16_lossy(&path[..size as usize]).to_ascii_lowercase();
        matches!(
            exe.rsplit('\\').next()?,
            "msedge.exe"
                | "chrome.exe"
                | "firefox.exe"
                | "brave.exe"
                | "vivaldi.exe"
                | "opera.exe"
                | "arc.exe"
        )
        .then_some(h.0 as usize)
    }
}
#[derive(Default)]
pub struct Page {
    pub lines: Vec<Line>,
    masks: Vec<Area>,
    bounds: Option<Area>,
    pub direct: bool,
}
impl Page {
    pub fn protect(&self, frame: &mut Arc<Frame>) {
        let Some((left, top, w, h)) = self.bounds else {
            return;
        };
        let outside = left != 0 || top != 0 || w != frame.area.2 || h != frame.area.3;
        if !outside && self.masks.is_empty() {
            return;
        }
        let f = Arc::make_mut(frame);
        let stride = f.area.2 as usize * 4;
        for (y, row) in f.data.chunks_exact_mut(stride).enumerate() {
            if (y as i32) < top || (y as i32) >= top + h {
                row.fill(255);
                continue;
            }
            row[..left as usize * 4].fill(255);
            row[(left + w) as usize * 4..].fill(255);
        }
        for &(x, y, w, h) in &self.masks {
            for j in y..y + h {
                let p = (j * f.area.2 + x) as usize * 4;
                f.data[p..p + w as usize * 4].fill(255);
            }
        }
    }
}
struct Request {
    handle: usize,
    frame: Arc<Frame>,
    lang: usize,
    response: SyncSender<Page>,
}
pub struct BrowserReader {
    tx: SyncSender<Request>,
    blocked_until: Instant,
    previous: Vec<(u64, u64)>,
    previous_window: usize,
}
// Keep only one batch of fingerprints. No screen pixels or text are retained.
fn fingerprints(frame: &Frame, lines: &[Line]) -> Vec<(u64, u64)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    lines
        .iter()
        .map(|line| {
            let mut key = DefaultHasher::new();
            line.text.hash(&mut key);
            let (x, y, w, h) = line.rect;
            let mut pixels = DefaultHasher::new();
            (w, h).hash(&mut pixels);
            for row in (y..y + h).step_by(3) {
                let start = ((row * frame.area.2 + x) * 4) as usize;
                pixels.write(&frame.data[start..start + w as usize * 4]);
            }
            (key.finish(), pixels.finish())
        })
        .collect()
}
fn inconsistent(old: &[(u64, u64)], new: &[(u64, u64)]) -> bool {
    let bad = new
        .iter()
        .filter(|p| old.iter().any(|v| v.0 == p.0) && !old.contains(p))
        .count();
    bad >= 3 && bad * 2 >= new.len()
}
impl BrowserReader {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Request>(1);
        std::thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            if let Ok(ui) =
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            {
                if let Ok(control) = ui.cast::<IUIAutomation2>() {
                    let _ = control.SetConnectionTimeout(350);
                    let _ = control.SetTransactionTimeout(550);
                }
                while let Ok(request) = rx.recv() {
                    let page =
                        read(&ui, request.handle, &request.frame, request.lang).unwrap_or_default();
                    let _ = request.response.send(page);
                }
            }
            CoUninitialize();
        });
        Self {
            tx,
            blocked_until: Instant::now(),
            previous: vec![],
            previous_window: 0,
        }
    }
    pub fn scan(&mut self, handle: usize, frame: &Arc<Frame>, lang: usize) -> Page {
        let mut page = self.query(handle, frame, lang);
        if page.direct {
            let mut marks = fingerprints(frame, &page.lines);
            if self.previous_window == handle && inconsistent(&self.previous, &marks) {
                // Edge may return pre-scroll text at intermediate coordinates.
                std::thread::sleep(Duration::from_millis(185));
                page = self.query(handle, frame, lang);
                marks = fingerprints(frame, &page.lines);
                if inconsistent(&self.previous, &marks) {
                    page.lines.clear();
                    page.direct = true;
                    marks.clear();
                }
            }
            self.previous = marks;
            self.previous_window = handle;
        }
        if page.bounds.is_none() {
            let mut rect = RECT::default();
            let valid = unsafe { GetWindowRect(HWND(handle as _), &mut rect) }.is_ok();
            page.bounds = Some(if valid {
                clipped(rect, frame.area).unwrap_or_default()
            } else {
                Area::default()
            });
        }
        page
    }
    fn query(&mut self, handle: usize, frame: &Arc<Frame>, lang: usize) -> Page {
        if Instant::now() < self.blocked_until || browser() != Some(handle) {
            return Page::default();
        }
        let (tx, rx) = mpsc::sync_channel(1);
        if self
            .tx
            .try_send(Request {
                handle,
                frame: frame.clone(),
                lang,
                response: tx,
            })
            .is_err()
        {
            return Page::default();
        }
        match rx.recv_timeout(Duration::from_millis(980)) {
            Ok(p) => p,
            Err(_) => {
                self.blocked_until = Instant::now() + Duration::from_secs(3);
                Page::default()
            }
        }
    }
}
fn clipped(rect: RECT, f: Area) -> Option<Area> {
    let x = rect.left.max(f.0);
    let y = rect.top.max(f.1);
    let r = rect.right.min(f.0 + f.2);
    let b = rect.bottom.min(f.1 + f.3);
    (r > x && b > y).then(|| (x - f.0, y - f.1, r - x, b - y))
}
fn overlaps(a: Area, b: Area) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}
fn ink(f: &Frame, (x, y, w, h): Area) -> bool {
    let (mut lo, mut hi) = (255, 0);
    for j in (y + 1..y + h - 1).step_by(2) {
        for i in (x..x + w).step_by((w / 160).max(1) as usize) {
            let p = (j * f.area.2 + i) as usize * 4;
            let v = f.data[p + 1];
            lo = lo.min(v);
            hi = hi.max(v);
            if hi - lo > 35 {
                return true;
            }
        }
    }
    false
}
fn blocked(kind: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_EditControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_SpinnerControlTypeId,
        UIA_SliderControlTypeId,
    ]
    .contains(&kind)
}
unsafe fn measured(
    range: &IUIAutomationTextRange,
    frame: Area,
    parent: Area,
) -> Option<(Area, i32)> {
    use windows::Win32::System::Ole::*;
    let a = range.GetBoundingRectangles().ok()?;
    if a.is_null() {
        return None;
    }
    struct Holder(*mut SAFEARRAY);
    impl Drop for Holder {
        fn drop(&mut self) {
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
    let _owned = Holder(a);
    if SafeArrayGetDim(a) != 1 || SafeArrayGetElemsize(a) != 8 {
        return None;
    }
    let count = SafeArrayGetUBound(a, 1).ok()? - SafeArrayGetLBound(a, 1).ok()? + 1;
    if !(4..=96).contains(&count) || count % 4 != 0 {
        return None;
    }
    let mut data = std::ptr::null_mut();
    SafeArrayAccessData(a, &mut data).ok()?;
    if data.is_null() {
        let _ = SafeArrayUnaccessData(a);
        return None;
    }
    let coords = std::slice::from_raw_parts(data as *const f64, count as usize).to_vec();
    SafeArrayUnaccessData(a).ok()?;
    let mut union = None;
    let mut height = 0;
    for v in coords.chunks_exact(4) {
        if v.iter().any(|n| !n.is_finite() || n.abs() > 100000.) {
            return None;
        }
        // Embedded illustrations in article links get their own very tall rect.
        if v[2] < 1.
            || v[3] < 1.
            || v[3] > 110.
            || (parent.3 > 200 && v[3] > 50. && (v[2] - v[3]).abs() < 3.)
        {
            continue;
        }
        let r = (
            v[0].round() as i32 - frame.0,
            v[1].round() as i32 - frame.1,
            v[2].round() as i32,
            v[3].round() as i32,
        );
        if r.0 < 0 || r.1 < 0 || r.0 + r.2 > frame.2 || r.1 + r.3 > frame.3 || !overlaps(r, parent)
        {
            return None;
        }
        height = height.max(r.3);
        union = Some(match union {
            None => r,
            Some(a) => combine(a, r),
        });
    }
    Some((union?, height))
}
fn combine(a: Area, b: Area) -> Area {
    let (x, y) = (a.0.min(b.0), a.1.min(b.1));
    (
        x,
        y,
        (a.0 + a.2).max(b.0 + b.2) - x,
        (a.1 + a.3).max(b.1 + b.3) - y,
    )
}
fn clean_banner(text: &str) -> &str {
    static DISMISS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|\s+)dismiss (?:alert|notification|banner)(?: \d+)?$").unwrap()
    });
    DISMISS.find(text).map_or(text, |m| &text[..m.start()])
}
// A single accessibility range can include both columns of a product row.
// Leave the site's own price in place. Require a real empty gap in the pixels.
fn product_cells(f: &Frame, line: &Line) -> Option<Vec<Line>> {
    static ROW: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(.+?) (out of stock|in stock|sold out|[$€£]\s*[\d.,]+)$").unwrap()
    });
    let (x, y, w, h) = line.rect;
    if w < 6 * h || h > 72 {
        return None;
    }
    let caps = ROW.captures(&line.text)?;
    let mut prior = None;
    let mut gap = (0, 0);
    for col in x..x + w {
        if ink(f, (col, y + h / 8, 1, h - h / 4)) {
            if let Some(prev) = prior {
                if col - prev > gap.1 - gap.0 {
                    gap = (prev, col)
                }
            }
            prior = Some(col);
        }
    }
    if gap.1 - gap.0 < 2 * h || gap.0 - x < h || x + w - gap.1 < h {
        return None;
    }
    let mut left = line.clone();
    left.text = caps[1].to_owned();
    left.rect.2 = gap.0 - x + 4;
    let mut cells = vec![left];
    if !caps[2].starts_with(['$', '€', '£']) {
        let mut right = line.clone();
        right.text = caps[2].to_owned();
        right.rect = (gap.1 - 3, y, x + w - gap.1 + 3, h);
        cells.push(right);
    }
    Some(cells)
}
fn coalesce(items: Vec<Line>) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    for mut item in items {
        if let Some(last) = out.last_mut() {
            let (x, y, w, h) = last.rect;
            let (u, v, _, d) = item.rect;
            let same_panel = [0, 8, 16].into_iter().all(|shift| {
                ((last.color >> shift) & 255).abs_diff((item.color >> shift) & 255) < 24
            });
            let inline = (y + h - v).abs() < last.height / 2
                && x.abs_diff(u) < last.height as u32
                && last.height.abs_diff(item.height) < 10;
            let gap = u - (x + w);
            let vertical = (y + h).min(v + d) - y.max(v);
            let horizontal = (x + w).min(u + item.rect.2) - x.max(u);
            let nested = vertical > 0
                && horizontal > 0
                && vertical * horizontal * 2 >= (w * h).min(item.rect.2 * d);
            let continuous = last.text.ends_with([',', '，', '-'])
                || item.text.chars().next().is_some_and(char::is_lowercase)
                || matches!(last.text.as_str(), "The" | "An" | "A" | "Learn")
                    && (gap <= last.height / 2 || inline);
            if nested
                || same_panel
                    && continuous
                    && ((inline && !last.text.ends_with(['.', '?', '!', ':']))
                        || (gap >= 0
                            && gap <= last.height / 2
                            && (v - y - h + last.height).abs() < 6
                            && d <= last.height * 2))
            {
                if last.text == item.text || last.text.contains(&item.text) {
                    continue;
                }
                if item.text.contains(&last.text) {
                    *last = item;
                    continue;
                }
                if last.text.len() + item.text.len() < 900 {
                    let expanded = combine(last.rect, item.rect);
                    last.text.push(' ');
                    last.text.push_str(&item.text);
                    last.rect = expanded;
                    last.height = last.height.max(item.height);
                    // A wrapped link may grow over its preceding article.
                    while out.len() > 1 {
                        let i = out.len() - 2;
                        if !overlaps(out[i].rect, out[i + 1].rect) {
                            break;
                        }
                        let following = out.pop().unwrap();
                        let first = &mut out[i];
                        first.rect = combine(first.rect, following.rect);
                        first.height = first.height.max(following.height);
                        first.text.push(' ');
                        first.text.push_str(&following.text);
                    }
                    continue;
                }
            }
        }
        if out.iter().any(|l| {
            let (a, b, c, d) = l.rect;
            let (x, y, w, h) = item.rect;
            (a + c).min(x + w) - a.max(x) > 2 && (b + d).min(y + h) - b.max(y) > 2
        }) {
            continue;
        }
        item.height = item.height.max(10);
        out.push(item)
    }
    out
}
unsafe fn read(ui: &IUIAutomation, handle: usize, f: &Frame, lang: usize) -> Option<Page> {
    let start = Instant::now();
    if browser() != Some(handle) {
        return None;
    }
    let root = ui.ElementFromHandle(HWND(handle as _)).ok()?;
    let condition = |kind: UIA_CONTROLTYPE_ID| {
        ui.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(kind.0))
            .ok()
    };
    let visible = ui
        .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
        .ok()?;
    let docs = ui
        .CreateAndCondition(&condition(UIA_DocumentControlTypeId)?, &visible)
        .ok()?;
    let doc = root.FindFirst(TreeScope_Descendants, &docs).ok()?;
    if doc.CurrentIsPassword().ok()?.as_bool() {
        return None;
    }
    let doc_rect = doc.CurrentBoundingRectangle().ok()?;
    let viewport = clipped(doc_rect, f.area)?;
    if viewport.2 < 180 || viewport.3 < 120 {
        return None;
    }
    let mut page = Page {
        bounds: Some(viewport),
        ..Page::default()
    };
    let pattern = doc
        .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        .ok();
    let mut filter = condition(UIA_TextControlTypeId)?;
    for k in [
        UIA_HyperlinkControlTypeId,
        UIA_ButtonControlTypeId,
        UIA_EditControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_SpinnerControlTypeId,
        UIA_SliderControlTypeId,
    ] {
        filter = ui.CreateOrCondition(&filter, &condition(k)?).ok()?;
    }
    let filter = ui.CreateAndCondition(&filter, &visible).ok()?;
    let cache = ui.CreateCacheRequest().ok()?;
    for p in [
        UIA_ControlTypePropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsPasswordPropertyId,
        UIA_IsKeyboardFocusablePropertyId,
    ] {
        cache.AddProperty(p).ok()?
    }
    let items = doc
        .FindAllBuildCache(TreeScope_Descendants, &filter, &cache)
        .ok()?;
    let n = items.Length().ok()?;
    if n > 2400 {
        return Some(page);
    }
    let mut candidates = vec![];
    for i in 0..n {
        let el = items.GetElement(i).ok()?;
        let Ok(rect) = el.CachedBoundingRectangle() else {
            continue;
        };
        let Some(r) = clipped(rect, f.area) else {
            continue;
        };
        if blocked(el.CachedControlType().ok()?)
            || el.CachedIsPassword().map_or(true, |v| v.as_bool())
        {
            page.masks.push(r);
            continue;
        }
        if (el.CachedControlType().ok()? == UIA_TextControlTypeId
            && el.CachedIsKeyboardFocusable().map_or(true, |v| v.as_bool()))
            || r.2 < 8
            || r.3 < 8
            || r.3 > 540
            || !overlaps(r, viewport)
            || r.0 < viewport.0
            || r.0 + r.2 > viewport.0 + viewport.2
            || r.2 != rect.right - rect.left
        {
            continue;
        }
        let partial = r.1 < viewport.1
            || r.1 + r.3 > viewport.1 + viewport.3
            || r.3 != rect.bottom - rect.top;
        if partial && r.3 <= 54 && r.1 < viewport.1 {
            continue;
        }
        candidates.push((el, r, partial));
    }
    let Some(pattern) = pattern else {
        return Some(page);
    };
    // Ask the provider for the nearest relevant ancestor in one call. Traversing
    // dozens of layout groups per link can otherwise time out on dense catalogues.
    let mut ancestors = condition(UIA_DocumentControlTypeId)?;
    for kind in [
        UIA_EditControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_SpinnerControlTypeId,
        UIA_SliderControlTypeId,
    ] {
        ancestors = ui.CreateOrCondition(&ancestors, &condition(kind)?).ok()?;
    }
    let private = ui
        .CreatePropertyCondition(UIA_IsPasswordPropertyId, &VARIANT::from(true))
        .ok()?;
    let walker = ui
        .CreateTreeWalker(&ui.CreateOrCondition(&ancestors, &private).ok()?)
        .ok()?;
    let mut ranges = None;
    let mut rejected = 0;
    for (el, r, partial) in candidates {
        if start.elapsed() > Duration::from_millis(880) {
            return Some(page);
        }
        if page.masks.iter().any(|&m| overlaps(m, r)) || !ink(f, r) {
            continue;
        }
        let Ok(parent) = walker.GetParentElement(&el) else {
            continue;
        };
        if !ui.CompareElements(&doc, &parent).is_ok_and(|v| v.as_bool()) {
            if parent.CurrentControlType().is_ok_and(blocked)
                || parent.CurrentIsPassword().is_ok_and(|v| v.as_bool())
            {
                page.masks.push(r)
            }
            continue;
        }
        // RangeFromChild restricts text reads to the validated visible static span.
        let Ok(range) = pattern.RangeFromChild(&el) else {
            rejected += 1;
            continue;
        };
        let (start_ep, end_ep) = (TextPatternRangeEndpoint_Start, TextPatternRangeEndpoint_End);
        // Chromium often returns a different visible range for each wrapped line.
        // A fully visible static child already has a bounded range. For a child
        // clipped by the viewport, intersect with BOTH ends of its visible span.
        if partial {
            let ranges = ranges.get_or_insert_with(|| {
                let Ok(list) = pattern.GetVisibleRanges() else {
                    return Vec::new();
                };
                (0..list.Length().unwrap_or(0).min(64))
                    .filter_map(|i| list.GetElement(i).ok())
                    .collect()
            });
            let inside = |v: &&IUIAutomationTextRange| {
                range
                    .CompareEndpoints(start_ep, *v, end_ep)
                    .is_ok_and(|x| x < 0)
                    && range
                        .CompareEndpoints(end_ep, *v, start_ep)
                        .is_ok_and(|x| x > 0)
            };
            let Some(first) = ranges.iter().find(inside) else {
                rejected += 1;
                continue;
            };
            let Some(last) = ranges.iter().rev().find(inside) else {
                rejected += 1;
                continue;
            };
            if range.CompareEndpoints(start_ep, first, start_ep).ok()? < 0 {
                range.MoveEndpointByRange(start_ep, first, start_ep).ok()?
            }
            if range.CompareEndpoints(end_ep, last, end_ep).ok()? > 0 {
                range.MoveEndpointByRange(end_ep, last, end_ep).ok()?
            }
        }
        if range
            .GetAttributeValue(UIA_IsReadOnlyAttributeId)
            .ok()
            .and_then(|v| bool::try_from(&v).ok())
            == Some(false)
        {
            page.masks.push(r);
            continue;
        }
        let layout = measured(&range, f.area, r);
        if partial && layout.is_none() {
            rejected += 1;
            continue;
        }
        let r = layout.map_or(r, |v| v.0);
        if r.3 < 11
            || r.0 < viewport.0
            || r.1 < viewport.1
            || r.0 + r.2 > viewport.0 + viewport.2
            || r.1 + r.3 > viewport.1 + viewport.3
        {
            continue;
        }
        if !ink(f, r) || page.masks.iter().any(|&m| overlaps(m, r)) {
            continue;
        }
        let Ok(value) = range.GetText(521) else {
            continue;
        };
        let raw = value
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut text = clean_banner(&raw).to_owned();
        let dismissed = text.len() < raw.len();
        if text.contains('\u{fffc}') && layout.is_some() && r.3 > 64 {
            text = text
                .replace('\u{fffc}', " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
        let mut r = r;
        // A sticky header can hide the first row without changing its
        // accessibility rectangle. Do not paint over its blank margin.
        if r.3 > 100 && r.1 - viewport.1 < 110 {
            let top = r.1;
            while r.1 - top < 86 && r.2 > 32 && !ink(f, (r.0 + 8, r.1, r.2 - 16, 5)) {
                r.1 += 1;
                r.3 -= 1;
            }
        }
        if dismissed && r.2 > r.3 * 5 {
            r.2 -= (layout.map_or(r.3, |v| v.1) * 3).min(100);
        }
        if partial
            && (text.eq_ignore_ascii_case("alert")
                || text.to_ascii_lowercase().starts_with("alert "))
        {
            continue;
        }
        if text.chars().count() > 520 {
            rejected += 1;
            continue;
        }
        if text.is_empty()
            || !translate::foreign(&text, lang)
            || text.contains('\u{fffc}')
            || text.chars().any(|ch| matches!(ch, '\u{e000}'..='\u{f8ff}'))
            || matches!(
                text.to_ascii_lowercase().as_str(),
                "dismiss alert" | "dismiss notification" | "toggle menu" | "dismiss banner"
            )
        {
            continue;
        }
        if page
            .lines
            .iter()
            .any(|l| l.rect == r || overlaps(l.rect, r) && l.text == text)
        {
            continue;
        }
        let chars = text.chars().count() as i32;
        let approx = ((r.2 as f64 * 1.95 * r.3 as f64 / chars.max(1) as f64)
            .sqrt()
            .round() as i32)
            .clamp(11, r.3.max(11));
        if r.3 > approx * 17 || r.2 < chars.min(8) * 3 {
            rejected += 1;
            continue;
        }
        let line = Line {
            rect: r,
            text,
            translated: String::new(),
            color: f.color(r),
            height: layout.map_or(approx, |v| v.1),
        };
        if let Some(cells) = product_cells(f, &line) {
            page.lines.extend(cells)
        } else {
            page.lines.push(line)
        }
    }
    if browser() != Some(handle) || doc.CurrentBoundingRectangle().ok()? != doc_rect {
        return None;
    }
    page.lines = coalesce(page.lines);
    page.lines
        .retain(|line| !page.masks.iter().any(|&mask| overlaps(mask, line.rect)));
    page.direct = page.lines.len() >= 3
        && page.lines.len() > rejected * 2
        && page.lines.iter().any(|l| l.text.len() >= 18);
    Some(page)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn product_stock_and_price() {
        let mut f = Frame {
            area: (0, 0, 380, 36),
            data: vec![255; 380 * 36 * 4],
        };
        let mut item = Line {
            rect: (0, 1, 380, 32),
            text: "4GB RAM Out of stock".into(),
            translated: String::new(),
            height: 32,
            color: 0xffffff,
        };
        assert!(product_cells(&f, &item).is_none());
        for x in (4..96).chain(255..375) {
            for y in 12..22 {
                f.data[4 * (380 * y + x) + 1] = 0;
            }
        }
        let cells = product_cells(&f, &item).unwrap();
        assert_eq!(cells.len(), 2);
        assert!(cells[0].rect.2 < 110 && cells[1].rect.0 > 240);
        assert_eq!(cells[1].text, "Out of stock");
        item.text = "2GB RAM $90.00".into();
        let cells = product_cells(&f, &item).unwrap();
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].text, "2GB RAM");
        assert_eq!(clean_banner("Discount 15% Dismiss alert 2"), "Discount 15%");
        assert_eq!(clean_banner("Dismiss alert 3"), "");
    }
    #[test]
    fn stale_after_scroll() {
        let old = [(1, 2), (2, 4), (3, 6), (4, 8)];
        assert!(inconsistent(&old, &[(1, 4), (2, 6), (3, 10), (5, 10)]));
        assert!(!inconsistent(&old, &[(1, 2), (2, 4), (3, 10), (5, 10)]));
    }
    #[test]
    fn article_link_and_colored_panels() {
        let row = |rect, t: &str, color| Line {
            rect,
            text: t.into(),
            height: 32,
            color,
            translated: String::new(),
        };
        let lines = coalesce(vec![
            row((100, 10, 46, 32), "The", 0),
            row((150, 10, 100, 32), "Geminids", 0),
            row((100, 10, 803, 141), ", which occur in December.", 0),
            row((100, 152, 803, 32), "another panel", 0xff00),
        ]);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].text.starts_with("The Geminids"));
    }
    #[test]
    fn wrapped_links_do_not_cover_each_other() {
        let line = |rect, text: &str| Line {
            rect,
            text: text.to_owned(),
            height: 24,
            color: 0,
            translated: String::new(),
        };
        let rows = coalesce(vec![
            line((10, 20, 300, 24), "Learn"),
            line((10, 44, 240, 24), "Rust"),
            line((10, 44, 302, 105), "by reading examples."),
            line((400, 20, 260, 24), "Second column."),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "Learn Rust by reading examples.");
        assert!(!overlaps(rows[0].rect, rows[1].rect));
    }
    #[test]
    fn clip_and_protect() {
        let mut f = Arc::new(Frame {
            area: (-10, 0, 30, 20),
            data: vec![0; 2400],
        });
        let p = Page {
            bounds: Some((3, 2, 22, 17)),
            masks: vec![(4, 8, 9, 2)],
            ..Page::default()
        };
        p.protect(&mut f);
        assert_eq!(f.data[0], 255);
        assert_eq!(f.data[4 * (30 * 8 + 4)], 255);
        assert_eq!(f.data[4 * (30 * 8 + 18)], 0);
        assert!(blocked(UIA_EditControlTypeId));
        assert!(blocked(UIA_ComboBoxControlTypeId));
    }
}
