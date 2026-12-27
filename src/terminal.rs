//! Split fixed-pitch controls before prose reflow. Only translate the ink
//! belonging to a label. Keys, IDs, measurements and symbols stay on screen.
use crate::vision::{Area, Frame, Line};
use regex::Regex;
use std::sync::LazyLock;
mod live;

struct Table {
    y: i32,
    cell: i32,
    left: i32,
    right: i32,
    bottom: i32,
}

fn pixel(f: &Frame, x: i32, y: i32) -> u32 {
    if f.area.2 <= 0 || f.area.3 <= 0 || f.data.len() < 4 {
        return 0;
    }
    let cx = x.clamp(0, f.area.2 - 1);
    let cy = y.clamp(0, f.area.3 - 1);
    let i = ((cy * f.area.2 + cx) * 4) as usize;
    if i + 2 >= f.data.len() {
        return 0;
    }
    u32::from_le_bytes([f.data[i + 2], f.data[i + 1], f.data[i], 0])
}

fn contrast(a: u32, b: u32) -> u32 {
    [0, 8, 16]
        .into_iter()
        .map(|s| ((a >> s) & 255u32).abs_diff((b >> s) & 255))
        .max()
        .unwrap()
}

// Require several headings on the same baseline and a compatible width.
// Bound the table to the header strip, even in a full desktop capture.
fn network_table(f: &Frame, lines: &[Line]) -> Option<Table> {
    for l in lines {
        let n = match l.text.to_ascii_lowercase().as_str() {
            "chipset" => 7,
            "vendor/id" => 9,
            "wps" => 3,
            _ => continue,
        };
        let (x, y, w, h) = l.rect;
        let cell = (w + n / 2) / n;
        if !(6..=48).contains(&cell) || h > 3 * cell {
            continue;
        }
        let mut left = x;
        let mut right = x + w;
        let mut kinds = 0u32;
        for other in lines {
            let (a, b, c, _) = other.rect;
            if (b - y).abs() > cell || (x - a).abs() > 100 * cell {
                continue;
            }
            kinds |= match other.text.to_ascii_lowercase().as_str() {
                s if s.starts_with("ssid") => 1,
                "ch" | "channel" => 2,
                s if s.ends_with("power") => 4,
                s if s.ends_with("encrypt") => 8,
                "wps" => 16,
                "chipset" => 32,
                "vendor/id" => 64,
                _ => continue,
            };
            left = left.min(a);
            right = right.max(a + c);
        }
        if kinds.count_ones() < 4 || kinds & 17 == 0 {
            continue;
        }
        // Follow a clear scanline just above or below the letters.
        let Some(row) = [
            y - 1,
            y - 2,
            y - 3,
            y - 4,
            y + h,
            y + h + 1,
            y + h + 2,
            y + h + 3,
        ]
        .into_iter()
        .find(|&b| {
            (0..f.area.3).contains(&b)
                && (left..right)
                    .step_by(3)
                    .all(|a| contrast(pixel(f, a, b), l.color) < 12)
        }) else {
            continue;
        };
        while left > 0 && contrast(pixel(f, left - 1, row), l.color) < 12 {
            left -= 1;
        }
        while right < f.area.2 && contrast(pixel(f, right, row), l.color) < 12 {
            right += 1;
        }
        let mut rows: Vec<_> = lines
            .iter()
            .filter(|r| {
                let (a, b, _, _) = r.rect;
                a >= left
                    && a < right
                    && b > y + cell
                    && matches!(
                        r.text.to_ascii_lowercase().as_str(),
                        "dbm" | "(psk)" | "wpa2" | "wpa3" | "wep" | "open"
                    )
            })
            .map(|r| r.rect.1)
            .collect();
        rows.sort_unstable();
        let mut bottom = y;
        for b in rows {
            if b - bottom > 4 * cell {
                break;
            }
            if b - bottom > cell {
                bottom = b;
            }
        }
        if bottom > y || kinds & 1 != 0 {
            return Some(Table {
                y,
                cell,
                left,
                right,
                bottom,
            });
        }
    }
    None
}

// Derive word positions from the pixels. OCR collapses repeated spaces and
// often includes an icon or a window border in the enclosing rectangle.
fn words(f: &Frame, r: Area, bg: u32, cell: i32) -> Vec<Area> {
    let (x, y, w, h) = r;
    let mut runs: Vec<Area> = vec![];
    for a in x.max(0)..(x + w).min(f.area.2) {
        let mut top = f.area.3;
        let mut end = 0;
        for b in y.max(0)..(y + h).min(f.area.3) {
            if contrast(pixel(f, a, b), bg) > 54 {
                top = top.min(b);
                end = b + 1;
            }
        }
        if top >= end {
            continue;
        }
        if let Some(p) = runs.last_mut().filter(|p| (a - p.0 - p.2) * 3 < cell * 2) {
            let t = top.min(p.1);
            *p = (p.0, t, a + 1 - p.0, end.max(p.1 + p.3) - t);
        } else {
            runs.push((a, top, 1, end - top));
        }
    }
    runs
}

fn label(out: &mut Vec<Line>, r: Area, bg: u32, src: &str, dst: &str) {
    out.push(Line {
        rect: r,
        cell: None,
        color: bg,
        height: r.3,
        text: src.into(),
        translated: dst.into(),
    });
}

fn span(parts: &[Area]) -> Area {
    let x = parts[0].0;
    let y = parts.iter().map(|p| p.1).min().unwrap();
    let end = parts.iter().map(|p| p.1 + p.3).max().unwrap();
    let last = parts.last().unwrap();
    (x, y, last.0 + last.2 - x, end - y)
}

fn network_term(s: &str) -> Option<&'static str> {
    match s.to_ascii_lowercase().as_str() {
        "ch" | "channel" | "channels" => Some("信道"),
        "power" | "signal" => Some("信号强度"),
        _ => term(s),
    }
}

fn term(s: &str) -> Option<&'static str> {
    Some(match s.to_ascii_lowercase().as_str() {
        "channel" | "channels" => "通道",
        "power" => "电源",
        "signal" => "信号",
        "encrypt" | "encryption" => "加密",
        "chipset" => "芯片组",
        "vendor/id" => "厂商/标识",
        "filter" => "筛选",
        "all" => "全部",
        "sort col" | "sort column" => "排序列",
        "sort order" => "排序顺序",
        "nickname" => "别名",
        "vault" => "保险库",
        "prefs" | "preferences" => "设置",
        "quit" | "exit" => "退出",
        "help" => "帮助",
        "refresh" => "刷新",
        "search" => "搜索",
        "back" => "返回",
        "save" => "保存",
        "copy" => "复制",
        "paste" => "粘贴",
        "cut" => "剪切",
        "stop" => "停止",
        "start" => "开始",
        "pause" => "暂停",
        "resume" => "继续",
        "scanner" => "扫描器",
        "data" => "数据",
        "clients" => "客户端",
        "client" => "客户端",
        "client acks" => "客户端确认",
        "bcast" => "广播",
        "beacon" => "信标",
        "silence" => "静音",
        "log" | "logs" => "日志",
        "events" => "事件",
        "history" => "历史记录",
        "status" => "状态",
        "progress" => "进度",
        "queue" => "队列",
        "hide silenced" => "隐藏静默网络",
        "filter by ssid." | "filter by ssid..." | "filter by ssid…" => "按网络名称筛选…",
        other => return state(other),
    })
}

fn state(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "ready" => "就绪",
        "running" => "运行中",
        "paused" => "已暂停",
        "pending" => "待处理",
        "completed" => "已完成",
        "enabled" => "已启用",
        "disabled" => "已禁用",
        _ => return None,
    })
}

static KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)(?:^|\s)(?:[^\s\w]?[a-z]|\^\w
           | (?:(?:ctrl|alt|shift|win)\+){1,3}[a-z0-9]
           | (?:(?:ctrl|alt|shift|win)\+){0,3}(?:esc|tab|enter|space|f\d\d?))\s+",
    )
    .unwrap()
});

// Count the labels independently of the hotkeys' spelling. A colored ^P
// may be read as a quote followed by P. Never redraw that part of the row.
fn shortcuts(f: &Frame, line: &Line, cell: i32, network: bool, out: &mut Vec<Line>) -> bool {
    let keys: Vec<_> = KEY.find_iter(&line.text).collect();
    if keys.first().is_none_or(|k| k.start() != 0) {
        return false;
    }
    let (x, y, w, h) = line.rect;
    let r = (x, y, w, h.min(cell * 2));
    let bg = f.color(r);
    let parts = words(f, r, bg, cell);
    let mut next = 0;
    let mut candidates = vec![];
    for (i, k) in keys.iter().enumerate() {
        let end = keys.get(i + 1).map_or(line.text.len(), |k| k.start());
        let name = line.text[k.end()..end].trim();
        let count = name.split_whitespace().count();
        if count == 0 || next + 1 + count > parts.len() {
            return false;
        }
        let key_len = k.as_str().trim().chars().count() as i32;
        if (key_len <= 3 && parts[next].2 > cell * 3)
            || (key_len > 3 && (parts[next].2 - cell * key_len).abs() > cell)
        {
            return false;
        }
        let bounds = span(&parts[next + 1..next + 1 + count]);
        if (bounds.2 - name.chars().count() as i32 * cell).abs() > cell {
            return false;
        }
        next += 1 + count;
        let dst = if network {
            network_term(name)
        } else {
            term(name)
        };
        label(&mut candidates, bounds, bg, name, dst.unwrap_or_default());
    }
    if next != parts.len() || candidates.is_empty() {
        return false;
    }
    out.extend(candidates);
    true
}

// Other terminal apps may have only the shortcut strip. Verify the
// pitch and each word gap before replacing any part of the OCR line.
fn menu(f: &Frame, lines: &mut Vec<Line>) -> Vec<Line> {
    let mut result = vec![];
    lines.retain(|l| {
        let (_, _, width, height) = l.rect;
        if width < 8 * height || !l.text.contains(' ') {
            return true;
        }
        let n = KEY.find_iter(&l.text).count();
        if n < 3 {
            return true;
        }
        let count = (l.text.chars().count() + n - 1) as i32;
        let cell = (width + count / 2) / count;
        if !(6..=48).contains(&cell) || height > cell * 3 || height < cell {
            return true;
        }
        let mut labels = vec![];
        if !shortcuts(f, l, cell, false, &mut labels)
            || labels.iter().filter(|l| !l.translated.is_empty()).count() < 2
        {
            return true;
        }
        for line in &mut labels {
            style(f, line, cell);
        }
        result.extend(labels);
        false
    });
    result
}

fn control(f: &Frame, l: &Line, cell: i32, out: &mut Vec<Line>) -> bool {
    let s = l.text.to_ascii_lowercase();
    if let Some(dst) = network_term(&s) {
        let mut r = l.rect;
        if s == "encrypt" && r.2 > cell * 9 {
            if let Some(last) = words(f, r, l.color, cell).last() {
                r = *last;
            }
        }
        if s == "ch" {
            // Use at most half a blank cell on each side. Stop at punctuation.
            let blank = |a| (r.1..r.1 + r.3).all(|b| contrast(pixel(f, a, b), l.color) < 32);
            let mut start = r.0;
            let mut end = r.0 + r.2;
            while start > 0 && r.0 - start < cell / 2 && blank(start - 1) {
                start -= 1;
            }
            while end < f.area.2 && end - r.0 - r.2 < cell / 2 && blank(end) {
                end += 1;
            }
            let start = (start + 1).min(r.0);
            r = (start, r.1, (end - 1).max(r.0 + r.2) - start, r.3);
        }
        label(out, r, l.color, &l.text, dst);
        return true;
    }
    if s.starts_with("ssid ") && s.ends_with(" aps)") {
        // Keep the actual count on screen even if the OCR digit is wrong.
        let parts = words(f, l.rect, l.color, cell);
        if let [first, _, last] = parts.as_slice() {
            label(out, *first, l.color, "SSID", "网络名");
            label(out, *last, l.color, "APs)", "个)");
        }
        return true;
    }
    let first = s.split_whitespace().next().unwrap_or("");
    let last = s.split_whitespace().last().unwrap_or("");
    if matches!(last, "power" | "encrypt") || matches!(first, "channel" | "encryption" | "power") {
        let parts = words(f, l.rect, l.color, cell);
        let mut tokens = l.text.split_whitespace();
        let Some(head) = tokens.next() else {
            return false;
        };
        let Some(tail) = tokens.next_back() else {
            return false;
        };
        for (name, r) in [(head, parts.first()), (tail, parts.last())] {
            if let (Some(dst), Some(&b)) = (network_term(name), r) {
                if (b.2 - name.len() as i32 * cell).abs() < cell {
                    label(out, b, f.color(b), name, dst);
                }
            }
        }
        return true;
    }
    false
}

fn status(f: &Frame, l: &Line, cell: i32, out: &mut Vec<Line>) -> bool {
    let parts = words(f, l.rect, l.color, cell);
    let tokens: Vec<_> = l.text.split_whitespace().collect();
    if parts.len() < 2 || tokens.is_empty() {
        return false;
    }
    let first = usize::from(parts[0].2 < 3 * cell && tokens[0].chars().count() <= 3);
    let text = tokens[first..].join(" ");
    let lower = text.to_ascii_lowercase();
    let w = &parts[first..];
    // A split inside an identifier can produce a different token count.
    // Anchor the words at both ends and leave the middle untouched.
    if lower.starts_with("decloaked ") {
        if (w[0].2 - 9 * cell).abs() <= cell {
            label(out, w[0], l.color, tokens[first], "已识别");
        }
        if lower.ends_with(" via probe response") && w.len() >= 5 {
            let tail = span(&w[w.len() - 3..]);
            if (tail.2 - 18 * cell).abs() <= cell {
                label(out, tail, l.color, "via Probe Response", "（来自探测响应）");
            }
        }
        return true;
    }
    if tokens.len() != parts.len() {
        return false;
    }
    let mut emit = |start: usize, end: usize, dst: &str| {
        label(
            out,
            span(&w[start..end]),
            l.color,
            &tokens[first + start..first + end].join(" "),
            dst,
        );
    };
    match lower.as_str() {
        "scanner initialized" => emit(0, w.len(), "扫描器已就绪"),
        s if s.starts_with("scanning with ")
            && w.len() >= 4
            && tokens[first + 3].starts_with("devic") =>
        {
            emit(0, 2, "正在扫描，使用");
            emit(3, 4, "台设备：");
        }
        s if s.contains(" is enabled") || s.contains(" is disabled") => {
            let Some(i) = tokens[first..]
                .iter()
                .position(|v| v.eq_ignore_ascii_case("is"))
            else {
                return false;
            };
            if i + 1 >= w.len() {
                return false;
            }
            let name = tokens[first..first + i].join(" ");
            let dst = match name.to_ascii_lowercase().as_str() {
                "wps pushbutton extraction" => "WPS 按钮提取功能",
                "auto-crack" => "自动破解",
                _ => return false,
            };
            let state = match tokens[first + i + 1]
                .trim_end_matches(['.', ',', ':', '!'])
                .to_ascii_lowercase()
                .as_str()
            {
                "enabled" => "已启用",
                "disabled" => "已禁用",
                _ => return false,
            };
            emit(0, i + 2, &format!("{dst}{state}"));
            if s.ends_with(" to toggle)") && w.len() == i + 6 && tokens[first + i + 2] == "(press" {
                emit(i + 2, i + 3, "（按");
                emit(i + 4, i + 6, "切换）");
            } else if s.contains(" change in prefs: ") && w.len() == i + 7 {
                emit(i + 3, i + 6, "可在设置中更改：");
            }
        }
        _ if first == 1 => {
            // Let the normal translator handle other messages individually.
            emit(0, w.len(), "");
        }
        _ => return false,
    }
    true
}

// Keep fragments of a single log entry together, never adjacent rows.
fn join_log(lines: &mut Vec<Line>, table: &Table, end: i32) {
    let c = table.cell;
    lines.sort_by_key(|l| l.rect.0);
    for i in 0..lines.len() {
        let (x, y, _, _) = lines[i].rect;
        if x < table.left
            || x >= table.left + 6 * c
            || y <= table.bottom + c
            || y >= end
            || lines[i].text.is_empty()
        {
            continue;
        }
        for j in i + 1..lines.len() {
            let r = lines[i].rect;
            let (a, b, w, _) = lines[j].rect;
            if a > r.0 + r.2 + 4 * c {
                break;
            }
            if a >= r.0 + r.2
                && a + w <= table.right
                && (y - b).abs() < c
                && lines[i].color == lines[j].color
            {
                lines[i].rect = span(&[r, lines[j].rect]);
                let tail = std::mem::take(&mut lines[j].text);
                lines[i].text.push(' ');
                lines[i].text.push_str(&tail);
            }
        }
    }
    lines.retain(|l| !l.text.is_empty());
}

// Use a high-contrast sample inside the glyph, not its antialiased edge.
fn style(f: &Frame, l: &mut Line, cell: i32) {
    let (x, y, w, h) = l.rect;
    let mut best = 0;
    let mut ink = 0;
    for b in y..y + h {
        for a in x..x + w.min(6 * cell) {
            let p = pixel(f, a, b);
            let d = contrast(p, l.color);
            if d > best {
                ink = p;
                best = d;
            }
        }
    }
    // Keep colored status glyphs. The painter adjusts their contrast.
    if best <= 54 && l.color & 255 < 80 {
        ink = 0xcccccc;
    }
    l.cell = Some(crate::vision::Cell { ink, log: None });
    let extra = (cell * 12 / 7 - h).max(0) / 2;
    let pad = extra.min(y).min(f.area.3 - y - h);
    l.rect = (x, y - pad, w, h + 2 * pad);
    l.height = cell * 3 / 2;
}

// A sparse pass can start partway through HH:MM:SS, or at the message.
// Only the measured column is shared between rows, never any clock digits.
pub(crate) fn clock_prefix(text: &str) -> usize {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:[01][0-9]|2[0-3])?:[0-5][0-9])?:[0-5][0-9] ").unwrap()
    });
    PREFIX.find(text).map_or(0, |m| m.end())
}

// Both colons of an eight-cell clock have the same two bands of dots.
pub(crate) fn clock_dots(f: &Frame, ink: Area, pitch: i32, color: u32) -> bool {
    let (a, b, c, d) = ink;
    let dot = |row: i32, phase: i32| {
        let mid = a + (phase * c + 8) / 16;
        (mid - pitch / 4..=mid + pitch / 4).any(|col| contrast(pixel(f, col, row), color) > 54)
    };
    let (mut strokes, mut pixels, mut prev) = (0, 0, false);
    for row in b..b + d {
        let marked = dot(row, 5);
        if marked != dot(row, 11) {
            return false;
        }
        strokes += (marked && !prev) as i32;
        pixels += marked as i32;
        prev = marked;
    }
    strokes == 2 && pixels * 3 <= 2 * d
}

pub(crate) struct ClockRow {
    pub index: usize,
    pub prefix: usize,
    pub stamp: Area,
    body: i32,
}

pub(crate) fn clock_rows(f: &Frame, lines: &[Line]) -> Vec<ClockRow> {
    let Some(seed) = lines.iter().find(|l| clock_prefix(&l.text) != 0) else {
        return vec![];
    };
    let (x, _, w, height) = seed.rect;
    let n = seed.text.chars().count() as i32;
    let pitch = (w + n / 2) / n;
    let body = x + clock_prefix(&seed.text) as i32 * pitch;
    if !(6..=36).contains(&pitch) || body < pitch * 9 || !(pitch..=3 * pitch).contains(&height) {
        return vec![];
    }
    let left = (body - 10 * pitch).max(0);
    let mut rows = vec![];
    for (index, line) in lines.iter().enumerate() {
        let (a, y, width, h) = line.rect;
        let prefix = clock_prefix(&line.text);
        let text = &line.text[prefix..];
        if (a + prefix as i32 * pitch - body).abs() > pitch / 2
            || (h - height).abs() > height / 3
            || line.color != seed.color
            || width > 1800
            || (width - line.text.chars().count() as i32 * pitch).abs() > 2 * pitch
            || !text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            || text.split_whitespace().nth(1).is_none()
            || crate::translate::verbatim(text)
        {
            continue;
        }
        let parts = words(f, (left, y, body + 2 * pitch - left, h), line.color, pitch);
        let [clock, start] = parts.as_slice() else {
            continue;
        };
        // OCR collapses repeated spaces. Use the measured start of the
        // message when a complete stamp is followed by a second blank cell.
        let gap = start.0 - clock.0 - clock.2;
        let double =
            prefix == 9 && gap * 2 >= pitch * 3 && (start.0 - body - pitch).abs() <= pitch / 2;
        if (clock.2 - 8 * pitch).abs() > pitch
            || (!double && (start.0 - body).abs() > pitch / 2)
            || gap > (if double { 3 } else { 2 }) * pitch
            || lines.iter().enumerate().any(|(j, other)| {
                let (b, t, w, d) = other.rect;
                j != index && b < start.0 && b + w > clock.0 && t < y + h && t + d > y
            })
        {
            continue;
        }
        rows.push(ClockRow {
            index,
            prefix,
            stamp: (clock.0, y, clock.2, h),
            body: start.0,
        });
    }
    rows.sort_by_key(|r| r.stamp.1);
    if rows.len() < 4 || rows.iter().all(|r| r.prefix == 0) {
        return vec![];
    }
    let count = rows.len() as i32 - 1;
    let step = (rows.last().unwrap().stamp.1 - rows[0].stamp.1 + count / 2) / count;
    if !(height..=3 * height).contains(&step)
        || rows
            .windows(2)
            .any(|pair| (pair[1].stamp.1 - pair[0].stamp.1 - step).abs() > 3)
    {
        return vec![];
    }
    rows
}

pub fn extract(
    f: &Frame,
    lines: &mut Vec<Line>,
    mut read: impl FnMut(Area) -> Option<String>,
) -> Vec<Line> {
    let Some(
        table @ Table {
            y,
            cell,
            left,
            right,
            bottom,
        },
    ) = network_table(f, lines)
    else {
        if let Some(out) = live::extract(f, lines, &mut read) {
            return out;
        }
        let mut out = live::tagged_log(f, lines);
        out.extend(menu(f, lines));
        let rows = clock_rows(f, lines);
        if rows.iter().filter(|r| r.prefix == 9).count() >= 3 {
            for row in rows.into_iter().filter(|r| r.prefix == 9) {
                let l = &mut lines[row.index];
                let (x, y, w, h) = l.rect;
                let mut message = l.clone();
                message.text.drain(..row.prefix);
                message.rect = (row.body, y, x + w - row.body, h);
                style(f, &mut message, (row.stamp.2 + 4) / 8);
                out.push(message);
                l.text.clear();
            }
            lines.retain(|l| !l.text.is_empty());
        }
        return out;
    };
    let mut out = vec![];
    let footer = lines
        .iter()
        .find(|l| {
            l.rect.1 > bottom
                && l.rect.0 >= left
                && l.rect.0 < right
                && KEY.find_iter(&l.text).count() >= 3
                && shortcuts(f, l, cell, true, &mut vec![])
        })
        .map(|l| l.rect.1);
    join_log(lines, &table, footer.unwrap_or(bottom + cell * 20));
    // Colored group captions next to a horizontal rule may be absent
    // from the page iterator. Require an independent single-line read.
    if let Some(e) = lines.iter().find(|l| {
        l.rect.0 >= left
            && l.rect.0 < right
            && l.rect.1 < y - cell
            && l.rect.1 > y - 8 * cell
            && l.text.to_ascii_lowercase().starts_with("encryption")
    }) {
        let (a, b, _, _) = e.rect;
        let band = (a - cell, b - 2 * cell, 14 * cell, cell * 3 / 2);
        for r in words(f, band, e.color, cell) {
            if r.2 >= cell * 4
                && r.3 >= cell
                && !lines
                    .iter()
                    .any(|l| (l.rect.0 - r.0).abs() < cell && (l.rect.1 - r.1).abs() < cell)
            {
                if let Some(s) = read(r) {
                    if let Some(dst) = network_term(&s) {
                        label(&mut out, r, e.color, &s, dst);
                    }
                }
                break;
            }
        }
    }
    lines.retain(|l| {
        let (x, b, w, _) = l.rect;
        if x < left - cell || x + w > right + 2 * cell {
            return true;
        }
        let dy = b - y;
        if dy > cell && b <= bottom + cell {
            return false;
        }
        if footer.is_some_and(|bar| (b - bar).abs() <= cell) {
            shortcuts(f, l, cell, true, &mut out);
            return false;
        }
        if (-9 * cell..=cell).contains(&dy) {
            if control(f, l, cell, &mut out)
                || dy.abs() <= cell
                || l.text.split_whitespace().any(|word| {
                    word.starts_with('v')
                        && word.contains('.')
                        && word[1..].chars().all(|c| c == '.' || c.is_ascii_digit())
                })
                || l.text.eq_ignore_ascii_case("vv")
            {
                return false;
            }
        }
        if (-14 * cell..-9 * cell).contains(&dy) {
            if l.text.to_lowercase().ends_with("usb wireless auditor") {
                let parts = words(f, l.rect, l.color, (l.rect.3 / 3).max(5));
                if parts.len() >= 3 {
                    label(
                        &mut out,
                        span(&parts[parts.len() - 3..]),
                        l.color,
                        "USB Wireless Auditor",
                        "USB 无线审计工具",
                    );
                    return false;
                }
            }
            if l.text.eq_ignore_ascii_case("xx") || l.text.eq_ignore_ascii_case("vv") {
                return false;
            }
        }
        if b > bottom + cell && b < footer.unwrap_or(bottom + cell * 20) {
            if status(f, l, cell, &mut out) {
                return false;
            }
        }
        true
    });
    for line in &mut out {
        let width = if line.rect.1 < y - 9 * cell {
            (line.rect.3 * 2 / 3).max(6)
        } else {
            cell
        };
        style(f, line, width);
    }
    // Align cells on each baseline. Descenders and uppercase letters have
    // different ink heights but share the same terminal row.
    out.sort_by_key(|l| l.rect.1);
    let mut rest = out.as_mut_slice();
    while let Some(head) = rest.first() {
        let n = rest
            .iter()
            .take_while(|l| l.rect.1 - head.rect.1 < cell / 2)
            .count();
        let (row, tail) = rest.split_at_mut(n);
        let top = row[0].rect.1;
        let end = row.iter().map(|l| l.rect.1 + l.rect.3).max().unwrap();
        if end - top <= 2 * cell {
            for l in row.iter_mut() {
                l.rect.1 = top;
                l.rect.3 = end - top;
            }
        }
        row.sort_by_key(|l| l.rect.0);
        rest = tail;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen() -> Frame {
        Frame {
            area: (0, 0, 800, 360),
            data: vec![0; 800 * 360 * 4],
        }
    }
    fn line(x: i32, y: i32, text: &str) -> Line {
        Line {
            rect: (x, y, text.chars().count() as i32 * 10, 14),
            height: 14,
            color: 0,
            cell: None,
            text: text.to_owned(),
            translated: String::new(),
        }
    }
    fn draw(f: &mut Frame, l: &Line) {
        for (i, ch) in l.text.chars().enumerate() {
            if ch == ' ' {
                continue;
            }
            let x = l.rect.0 + 10 * i as i32;
            for b in l.rect.1..l.rect.1 + 14 {
                for a in x..x + 9 {
                    let j = ((b * f.area.2 + a) * 4) as usize;
                    f.data[j..j + 3].fill(233);
                }
            }
        }
    }

    #[test]
    fn menu_preserves_keys_and_separates_unknown_actions() {
        let mut f = screen();
        let mut row = line(10, 210, "F1 Help  r Reload  q Quit");
        draw(&mut f, &row);
        row.text = row.text.replace("  ", " ");
        let mut lines = vec![row];
        let out = extract(&f, &mut lines, |_| None);
        assert!(lines.is_empty());
        assert_eq!(
            out.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["Help", "Reload", "Quit"]
        );
        assert_eq!(out[0].rect.0, 40);
        assert_eq!(out[2].translated, "退出");
        assert!(out[1].translated.is_empty());
    }
    #[test]
    fn menu_preserves_measured_modifier_keys_and_named_keys() {
        for (text, actions) in [
            (
                "Ctrl+S Save  Ctrl+Shift+R Refresh  Esc Quit",
                ["Save", "Refresh", "Quit"],
            ),
            (
                "Ctrl+X Cut  Ctrl+C Copy  Ctrl+V Paste",
                ["Cut", "Copy", "Paste"],
            ),
            (
                "Alt+F1 Help  Space Pause  Enter Resume",
                ["Help", "Pause", "Resume"],
            ),
        ] {
            let mut f = screen();
            let mut row = line(10, 210, text);
            draw(&mut f, &row);
            row.text = text.replace("  ", " ");
            let mut lines = vec![row];
            let out = extract(&f, &mut lines, |_| None);
            assert!(lines.is_empty());
            assert_eq!(out.len(), 3);
            for (label, name) in out.iter().zip(actions) {
                assert_eq!(label.text, name);
                assert_eq!(label.rect.0, 10 + text.find(name).unwrap() as i32 * 10);
                assert_eq!(label.rect.2, name.len() as i32 * 10 - 1);
                assert!(!label.translated.is_empty());
            }
        }
    }
    #[test]
    fn mismatched_modifier_key_width_keeps_the_original_row() {
        let mut f = screen();
        let mut row = line(10, 210, "F1 Save  Ctrl+R Refresh  Esc Quit");
        draw(&mut f, &row);
        row.text = "Ctrl+S Save Ctrl+R Refresh Esc Quit".into();
        let mut lines = vec![row.clone()];
        assert!(extract(&f, &mut lines, |_| None).is_empty());
        assert_eq!(lines, [row]);
    }
    #[test]
    fn joined_clocks_remain_outside_the_translated_log_and_its_guard() {
        for stamp in [
            "12:34:56",
            "[09:08:07]",
            "00:00:01.625",
            "[09:08:07,123]",
            "12:34:56.123456",
            "00:00:01.123456789Z",
        ] {
            let mut f = screen();
            let mut lines = vec![line(10, 15, "LOG")];
            for i in 0..4 {
                lines.push(line(10, 37 + 22 * i, &format!("{stamp} Running job")));
            }
            for l in &lines {
                draw(&mut f, l);
            }
            let out = extract(&f, &mut lines, |_| None);
            assert!(lines.is_empty());
            let rows: Vec<_> = out
                .iter()
                .filter(|l| l.cell.unwrap().log.is_some())
                .collect();
            assert_eq!(rows.len(), 4);
            let start = 10 + (stamp.len() as i32 + 1) * 10;
            assert!(rows.iter().all(|l| l.rect.0 == start
                && l.text == "Running job"
                && l.translated == "正在执行任务"));
            let mut next = f.clone();
            next.data[((42 * 800 + start - 12) * 4) as usize] = 0;
            assert!(f.matches_line(&next, rows[0]));
            next.data[((42 * 800 + start + 1) * 4) as usize] = 0;
            assert!(!f.matches_line(&next, rows[0]));
        }
    }
    #[test]
    fn verified_log_columns_strip_only_the_time_and_severity() {
        let mut f = screen();
        let mut lines = vec![];
        let messages = [
            "Scanning source files.",
            "Starting upload.",
            "Upload failed. The server is busy.",
            "Upload complete. All files are up to date.",
        ];
        for (i, tag) in ["[INFO]", "[INFO]", "[WARN]", "[DONE]"].iter().enumerate() {
            let y = 20 + i as i32 * 30;
            let full = line(20, y, &format!("18:21:07 {tag} {}", messages[i]));
            draw(&mut f, &full);
            // The synthetic font otherwise draws solid blocks for colons.
            for x in [40, 70] {
                for b in y..y + 14 {
                    if !matches!(b - y, 3 | 4 | 9 | 10) {
                        let k = ((b * 800 + x) * 4) as usize;
                        f.data[k..k + 9 * 4].fill(0);
                    }
                }
            }
            if i == 2 {
                lines.push(full);
            } else {
                if i == 1 {
                    let mut fragment = line(50, y, "Zal,");
                    fragment.rect.2 = 20;
                    lines.push(fragment);
                    lines.push(line(70, y, ":96 [INFO]"));
                } else {
                    lines.push(line(110, y, tag));
                }
                lines.push(line(180, y, messages[i]));
            }
        }
        let adjacent = line(670, 20, "Help");
        lines.push(adjacent.clone());
        let original = lines.clone();
        let out = extract(&f, &mut lines, |_| None);
        assert_eq!(lines, [adjacent]);
        assert_eq!(
            out.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            messages
        );
        assert!(out
            .iter()
            .all(|l| l.rect.0 == 180 && l.cell.unwrap().log.unwrap().left > 169));
        let mut changed = f.clone();
        changed.data[(23 * 800 + 21) * 4] = 0;
        changed.data[(23 * 800 + 111) * 4] = 0;
        assert!(f.matches_line(&changed, &out[0]));
        changed.data[(23 * 800 + 181) * 4] = 0;
        assert!(!f.matches_line(&changed, &out[0]));

        // Without two dot pairs, a level alone cannot establish a fourth row.
        let mut invalid = original.clone();
        draw(&mut f, &line(40, 20, "X"));
        assert!(live::tagged_log(&f, &mut invalid).is_empty());
        assert_eq!(invalid, original);
    }

    #[test]
    fn a_second_blank_cell_after_an_observed_clock_keeps_its_pixels() {
        let mut f = screen();
        let mut lines = Vec::new();
        for i in 0..4 {
            let mut row = line(10, 37 + 22 * i, "12:34:56  Processing the selected item");
            draw(&mut f, &row);
            row.text = row.text.replace("  ", " ");
            lines.push(row);
        }
        let rows = clock_rows(&f, &lines);
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.body == 110 && r.prefix == 9));
    }
    #[test]
    fn invalid_clocks_and_missing_gaps_do_not_create_a_log() {
        for stamp in [
            "25:12:34",
            "12:60:34",
            "12:34:56,12",
            "12:34:56.1234567890",
            "[12:34:56.123",
            "12:34:56",
        ] {
            let mut f = screen();
            let mut lines = vec![line(10, 15, "LOG")];
            for i in 0..4 {
                let row = line(10, 37 + 22 * i, &format!("{stamp} Running job"));
                if stamp == "12:34:56" {
                    draw(&mut f, &line(10, row.rect.1, "12:34:56XRunning job"));
                } else {
                    draw(&mut f, &row);
                }
                lines.push(row);
            }
            let original = lines.clone();
            assert!(extract(&f, &mut lines, |_| None).is_empty());
            assert_eq!(lines, original);
        }
    }
    #[test]
    fn no_shortcuts_without_matching_word_positions() {
        let mut lines = vec![
            line(10, 70, "s Save r Refresh q Quit"),
            line(60, 10, "CHIPSET"),
            line(180, 10, "WPS"),
        ];
        let original = lines.clone();
        assert!(extract(&screen(), &mut lines, |_| None).is_empty());
        assert_eq!(lines, original);
    }
    #[test]
    fn network_terms_do_not_escape_the_table() {
        let mut f = screen();
        let mut lines = vec![
            line(30, 80, "SSID"),
            line(140, 80, "CH"),
            line(220, 80, "POWER"),
            line(310, 80, "WPS"),
            line(410, 80, "CHIPSET"),
            line(20, 100, "Home"),
            line(230, 100, "dBm"),
            line(40, 120, "Settings"),
            line(230, 120, "dBm"),
            line(220, 260, "Power"),
            line(690, 100, "Save"),
        ];
        for l in &lines {
            draw(&mut f, l);
        }
        for i in 0..360 {
            f.data[(i * 800 + 600) * 4..(i * 800 + 601) * 4].fill(255);
        }
        let labels = extract(&f, &mut lines, |_| None);
        assert!(labels.iter().any(|l| l.translated == "信号强度"));
        assert!(labels.iter().all(|l| l.rect.1 < 100));
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().any(|l| l.text == "Power"));
        assert!(lines.iter().any(|l| l.text == "Save"));
    }
    #[test]
    fn status_punctuation_never_inverts_the_state() {
        for (suffix, expected) in [
            ("enabled.", "已启用"),
            ("DISABLED,", "已禁用"),
            ("enabledXYZ", ""),
        ] {
            let mut f = screen();
            let l = line(12, 11, &format!("@ WPS PushButton Extraction is {suffix}"));
            draw(&mut f, &l);
            let mut labels = vec![];
            let matched = status(&f, &l, 10, &mut labels);
            if expected.is_empty() {
                assert!(!matched && labels.is_empty());
            } else {
                assert!(matched && labels[0].translated.ends_with(expected));
            }
        }
    }
    #[test]
    fn split_identifier_is_never_translated() {
        let mut f = screen();
        let mut l = line(
            12,
            11,
            "@ Decloaked 01:02:03:04:05:06 > Cafe via Probe Response",
        );
        draw(&mut f, &l);
        l.text = l.text.replace("05:06", "05:0 6");
        let mut labels = vec![];
        assert!(status(&f, &l, 10, &mut labels));
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].text, "Decloaked");
        assert_eq!(labels[1].text, "via Probe Response");
    }
    #[test]
    fn pixel_clamps_out_of_bounds_coordinates() {
        let f = Frame {
            area: (0, 0, 2, 2),
            data: vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ],
        };
        assert_eq!(pixel(&f, -5, -5), 0x0a141e);
        assert_eq!(pixel(&f, 99, 99), 0x646e78);
        assert_eq!(
            pixel(
                &Frame {
                    area: (0, 0, 0, 0),
                    data: vec![]
                },
                0,
                0
            ),
            0
        );
    }
}
