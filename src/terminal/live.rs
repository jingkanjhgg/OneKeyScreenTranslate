//! Fixed-pitch event panes and telemetry. Keep changing values out of
//! translation requests and out of the pixels which validate their labels.
use super::*;
use crate::vision::LogBand;

fn heading(s: &str) -> bool {
    // A corner of the frame can be read as a short prefix ("m~ LOG").
    let s = s
        .split_once(' ')
        .filter(|(prefix, _)| {
            prefix.chars().count() <= 3 && prefix.chars().any(|c| !c.is_alphanumeric())
        })
        .map_or(s, |(_, name)| name);
    matches!(
        s.trim_start_matches(|c: char| !c.is_alphanumeric())
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "log" | "logs" | "events" | "history"
    )
}

fn entry(l: &Line) -> bool {
    l.text
        .chars()
        .filter(char::is_ascii_alphabetic)
        .take(3)
        .count()
        >= 3
        && !l
            .text
            .split_whitespace()
            .next()
            .is_some_and(|t| t.matches(':').count() >= 2 && t.chars().any(|c| c.is_ascii_digit()))
}

// OCR may include the clock and its message in one rectangle. Verify the
// printed clock's width and word boundaries before removing it from the row.
fn timed_message(f: &Frame, l: &Line) -> Option<Line> {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](?:\.[0-9]{1,9}|,[0-9]{3})?Z?$")
            .unwrap()
    });
    let (stamp, text) = l.text.split_once(' ')?;
    let time = stamp
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .unwrap_or(stamp);
    if !CLOCK.is_match(time) || crate::translate::verbatim(text) {
        return None;
    }
    let (x, y, w, h) = l.rect;
    let n = l.text.chars().count() as i32;
    let pitch = (w + n / 2) / n;
    if !(6..=48).contains(&pitch) || h < pitch || h > pitch * 3 {
        return None;
    }
    let parts = words(f, l.rect, l.color, pitch);
    let start = parts.get(1)?.0;
    if parts.len() != 1 + text.split_whitespace().count()
        || (parts[0].2 - stamp.len() as i32 * pitch).abs() > pitch
        || start - parts[0].0 - parts[0].2 < 3
    {
        return None;
    }
    Some(Line {
        rect: (start, y, x + w - start, h),
        text: text.into(),
        ..l.clone()
    })
}

struct Tagged {
    prefix: usize,
    source: usize,
    stamp: Area,
    body: Line,
    pitch: i32,
}

// A log without a heading may arrive as "HH:MM:SS [WARN] message"
// or as a clipped level and a separate message. Verify both gaps and
// the two printed colons even if the reader missed the time completely.
fn tagged_row(f: &Frame, lines: &[Line], i: usize) -> Option<Tagged> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]|(?::[0-9]{2}){1,2}) )?(\[(?:INFO|WARN|DONE|DEBUG|ERROR|TRACE|FATAL|OK)\])(?: (.+))?$").unwrap()
    });
    let prefix = &lines[i];
    let (a, y, width, h) = prefix.rect;
    if !prefix.text.contains('[') || !(9..=72).contains(&h) {
        return None;
    }
    let captures = TAG.captures(&prefix.text)?;
    let tag = captures.get(1)?;
    let joined = captures.get(2);
    let source = if joined.is_some() {
        i
    } else {
        lines.iter().position(|l| {
            let (x, v, _, d) = l.rect;
            (h / 4..=h * 3 / 2).contains(&(x - a - width))
                && (v - y).abs() <= h / 4
                && (d - h).abs() <= h / 3
                && contrast(l.color, prefix.color) < 12
                && entry(l)
        })?
    };
    let mut body = lines[source].clone();
    let (x, v, w, d) = body.rect;
    let n = body.text.chars().count() as i32;
    let pitch = (w + n / 2) / n;
    let start = x + joined.map_or(0, |m| m.start() as i32) * pitch;
    if !(6..=36).contains(&pitch) || !(pitch..=3 * pitch).contains(&h) {
        return None;
    }
    let left = (start - (12 + tag.len() as i32) * pitch).max(0);
    let parts = words(
        f,
        (left, y, start + 2 * pitch - left, h),
        prefix.color,
        pitch,
    );
    let [stamp, level, first] = parts.as_slice() else {
        return None;
    };
    if (stamp.2 - 8 * pitch).abs() > pitch
        || stamp.3 < h / 2
        || (level.2 - tag.len() as i32 * pitch).abs() > pitch
        || (level.0 - a - tag.start() as i32 * pitch).abs() > pitch / 2
        || (first.0 - start).abs() > pitch / 2
        || level.0 - stamp.0 - stamp.2 > 2 * pitch
        || first.0 - level.0 - level.2 > 2 * pitch
        || !clock_dots(f, *stamp, pitch, prefix.color)
    {
        return None;
    }
    if let Some(m) = joined {
        body.text = m.as_str().into();
        body.rect = (first.0, v, x + w - first.0, d);
    }
    if !entry(&body) || crate::translate::verbatim(&body.text) {
        return None;
    }
    Some(Tagged {
        prefix: i,
        source,
        stamp: *stamp,
        body,
        pitch,
    })
}

pub(super) fn tagged_log(f: &Frame, lines: &mut Vec<Line>) -> Vec<Line> {
    let mut rows: Vec<_> = (0..lines.len())
        .filter_map(|i| tagged_row(f, lines, i))
        .collect();
    if !(4..=96).contains(&rows.len()) {
        return vec![];
    }
    rows.sort_by_key(|r| r.stamp.1);
    let first = &rows[0];
    let count = rows.len() as i32;
    let step = (rows.last().unwrap().stamp.1 - first.stamp.1 + (count - 1) / 2) / (count - 1);
    let top = first.stamp.1 + first.stamp.3 / 2 - step / 2 + 1;
    if !(12..=84).contains(&step)
        || top < 1
        || top + step * count - 1 > f.area.3
        || rows.iter().enumerate().any(|(i, r)| {
            let (_, y, _, h) = r.body.rect;
            let slot = top + i as i32 * step;
            (r.pitch - first.pitch).abs() > 1
                || (r.stamp.0 - first.stamp.0).abs() > 3
                || (r.stamp.1 - first.stamp.1 - i as i32 * step).abs() > 3
                || (r.body.rect.0 - first.body.rect.0).abs() > first.pitch / 2
                || y < slot
                || y + h > slot + step - 2
        })
    {
        return vec![];
    }
    let left = rows.iter().map(|r| r.body.rect.0).min().unwrap() - first.pitch / 3;
    let right = (rows
        .iter()
        .map(|r| r.body.rect.0 + r.body.rect.2)
        .max()
        .unwrap()
        + first.pitch)
        .min(f.area.2);
    let band = LogBand {
        top,
        left,
        right,
        step,
        count,
    };
    let mut out = vec![];
    for r in &rows {
        if !message(f, &mut out, band, &r.body) {
            return vec![];
        }
    }
    for r in &rows {
        lines[r.prefix].text.clear();
        lines[r.source].text.clear();
    }
    // Discard stray OCR only inside the independently verified clock ink.
    lines.retain(|l| {
        !l.text.is_empty()
            && !rows.iter().any(|r| {
                let (x, y, w, h) = l.rect;
                let (a, b, c, d) = r.stamp;
                x >= a - 2 && x + w <= a + c + 2 && y >= b - 3 && y + h <= b + d + 3
            })
    });
    out
}

// Require a caption and several equally spaced, possibly indented rows. Estimate
// the pitch over the whole run so one-pixel OCR rounding does not accumulate.
fn grid(lines: &[Line], f: &Frame) -> Option<(Area, LogBand)> {
    let mut heads = lines.iter().filter(|l| heading(&l.text)).peekable();
    heads.peek()?;
    let timed: Vec<_> = lines.iter().filter_map(|l| timed_message(f, l)).collect();
    for head in heads {
        let (a, b, _, h) = head.rect;
        for first in lines.iter().chain(&timed).filter(|l| {
            l.rect.0 >= a
                && l.rect.0 - a < 32 * h
                && l.rect.1 > b + h
                && l.rect.1 - b <= 3 * h
                && l.rect.2 > 5 * h
                && entry(l)
        }) {
            let (x, y, _, lh) = first.rect;
            let mut rows: Vec<_> = lines
                .iter()
                .chain(&timed)
                .filter(|r| {
                    let (u, v, w, d) = r.rect;
                    (x - u).abs() <= lh * 5 / 2
                        && v >= y
                        && w >= lh * 2
                        && d >= lh / 2
                        && d <= lh * 3 / 2
                        && r.color == first.color
                        && entry(r)
                })
                .map(|r| r.rect)
                .collect();
            rows.sort_by_key(|r| r.1);
            if rows.len() < 4 {
                continue;
            }
            let mut gaps: Vec<_> = rows.windows(2).take(6).map(|p| p[1].1 - p[0].1).collect();
            gaps.sort_unstable();
            let guess = gaps[gaps.len() / 2];
            if !(12..=84).contains(&guess) || guess < lh || guess > 2 * lh {
                continue;
            }
            let n = rows
                .windows(2)
                .take(95)
                .take_while(|r| (r[1].1 - r[0].1 - guess).abs() <= 3)
                .count()
                + 1;
            if n < 4 {
                continue;
            }
            rows.truncate(n);
            let mut count = n as i32;
            let step = (rows[n - 1].1 - y + (count - 1) / 2) / (count - 1);
            let mut origins: Vec<_> = rows
                .iter()
                .enumerate()
                .map(|(i, r)| r.1 + r.3 / 2 - i as i32 * step)
                .collect();
            origins.sort_unstable();
            let mut top = origins[n / 2] - step / 2 + 1;
            if top < 1 || origins[n - 1] - origins[0] > step / 3 {
                continue;
            }
            // A capture can end inside the last row's bottom padding. Shift
            // only if every glyph still fits in its own complete paint box.
            let limit = f.area.3 + 1 - step * count;
            if top > limit {
                if top - limit > step / 6
                    || limit <= b + h
                    || rows.iter().enumerate().any(|(i, r)| {
                        let start = limit + i as i32 * step;
                        r.1 < start || r.1 + r.3 > start + step - 2
                    })
                {
                    continue;
                }
                top = limit;
            }
            let left = (rows.iter().map(|r| r.0).min()? - step / 4).max(0);
            let right = (rows.iter().map(|r| r.0 + r.2).max()? + step).min(f.area.2);
            // Only an established grid may extend to a short status above
            // its first long message. Keep the original heading and anchors.
            if n < 96 && top - step > b + h {
                let mut previous = lines.iter().chain(&timed).filter(|r| {
                    let (u, v, w, d) = r.rect;
                    (x - u).abs() <= 3
                        && u >= left
                        && u + w <= right
                        && (2 * lh..=5 * h).contains(&w)
                        && (lh / 2..=3 * lh / 2).contains(&d)
                        && v >= top - step
                        && v + d <= top - 2
                        && (v + d / 2 - (top - step / 2)).abs() <= 3
                        && r.color == first.color
                        && state(&r.text.to_ascii_lowercase()).is_some()
                });
                if previous.next().is_some() && previous.next().is_none() {
                    top -= step;
                    count += 1;
                }
            }
            return Some((
                head.rect,
                LogBand {
                    top,
                    left,
                    right,
                    step,
                    count,
                },
            ));
        }
    }
    None
}

fn message(f: &Frame, out: &mut Vec<Line>, band: LogBand, l: &Line) -> bool {
    let timed = timed_message(f, l);
    let l = timed.as_ref().unwrap_or(l);
    let (x, y, w, h) = l.rect;
    let step = band.step;
    let i = (y + h / 2 - band.top).div_euclid(step);
    if !(0..band.count).contains(&i)
        || x < band.left
        || x >= band.left + 3 * step
        || x + w > band.right
        || !entry(l)
    {
        return false;
    }
    let top = band.top + i * step;
    if (y + h / 2 - (top + step / 2)).abs() > step / 3 {
        return false;
    }
    let guard = band.guard(top);
    let mut row = l.clone();
    style(f, &mut row, step / 2);
    row.rect = (x, top, w, step - 2);
    row.cell.as_mut().unwrap().log = Some(band);
    // A row can have separate OCR boxes for an ID and a message. Only
    // the widest box owns the scroll slot. Track the others independently.
    if let Some(prev) = out
        .iter_mut()
        .find(|p| p.rect.1 == top && p.cell.is_some_and(|c| c.log == Some(band)))
    {
        if x < prev.rect.0 + prev.rect.2 && prev.rect.0 < x + w {
            return true;
        }
        let shorter = if w > prev.rect.2 { prev } else { &mut row };
        shorter.cell.as_mut().unwrap().log = None;
    } else if let Some(prev) = out.iter().find(|p| {
        p.cell.is_some_and(|c| c.log == Some(band))
            && (p.rect.0 - x).abs() <= step / 2
            && f.same_at(f, guard, p.rect.1 - top)
    }) {
        row.text.clone_from(&prev.text);
        row.rect.0 = prev.rect.0;
        row.rect.2 = prev.rect.2;
    }
    out.push(row);
    true
}

// Short technical status messages lose their subject or change meaning
// in isolation. Keep these readings local to the event pane.
fn status_text(s: &str) -> Option<&'static str> {
    let lower = s.to_ascii_lowercase();
    Some(match lower.as_str() {
        "deauth" => "解除认证",
        "autodeauth" => "自动解除认证",
        "deauth all" => "全部解除认证",
        "deauth forcing a re-handshake" => "解除认证，强制重新握手",
        "spoofing csa beacons (channel switch announcement)" => {
            "正在伪造含信道切换公告（CSA）的信标帧"
        }
        s if s.starts_with("deauthing all clients (ap")
            && s.ends_with("broadcast)")
            && matches!(
                s.trim_start_matches("deauthing all clients (ap")
                    .trim_end_matches("broadcast)")
                    .trim(),
                ">" | "»" | "→" | "っ"
            ) =>
        {
            "正在解除所有客户端的认证（接入点 → 广播）"
        }
        _ => return None,
    })
}

fn literal(s: &str) -> bool {
    let t = s.trim();
    let digits = t.chars().filter(char::is_ascii_digit).count();
    t.contains(" PIN")
        || (digits >= 2 && (t.matches(':').count() >= 2 || !t.contains(' ') || t.contains(" v")))
        || t.split_whitespace()
            .all(|v| v.len() <= 5 && v.chars().all(|c| !c.is_ascii_lowercase()))
        || t.ends_with("/s")
        || t.to_ascii_lowercase().ends_with("dbm")
}

// Separate captions from counts, timestamps, units and protocol values.
// Clip a colon-attached number by measuring the monospaced prefix only.
fn caption(f: &Frame, l: &Line, cell: i32, out: &mut Vec<Line>) -> bool {
    let s = l.text.trim();
    let (x, y, w, h) = l.rect;
    if heading(s) {
        let name = s
            .split_whitespace()
            .last()
            .unwrap_or(s)
            .trim_start_matches(|c: char| !c.is_alphanumeric());
        if let Some(dst) = term(name) {
            let r = words(f, l.rect, l.color, cell)
                .last()
                .copied()
                .unwrap_or(l.rect);
            label(out, r, l.color, name, dst);
            return true;
        }
    }
    // Row pitch includes line spacing. Estimate the glyph pitch separately
    // for compact labels and never include the live value in the guard.
    let n = s.chars().count().max(1) as i32;
    let measured = ((w + n / 2) / n).clamp(cell * 3 / 4, cell * 5 / 4);
    if let Some((key, value)) = s.split_once(':') {
        if let Some(dst) = term(key) {
            let unit = value.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, ' ' | '.' | ',' | '+' | '-' | '−')
            });
            let dst = match unit {
                "W" | "mW" | "kW" | "MW" if key.eq_ignore_ascii_case("power") => "功率",
                "dBm"
                    if key.eq_ignore_ascii_case("power") || key.eq_ignore_ascii_case("signal") =>
                {
                    "信号强度"
                }
                _ => dst,
            };
            let runs = words(f, l.rect, l.color, measured);
            let pitch = if runs.len() <= 1 {
                cell.min(measured)
            } else {
                measured
            };
            let width = (key.chars().count() as i32 * pitch).min(w);
            if let Some(&first) = runs.first().filter(|r| {
                !key.contains(' ')
                    && (r.2 - width).abs() <= measured * 3 / 2
                    && (value.trim().is_empty() || runs.len() > 1)
            }) {
                label(out, first, l.color, &format!("{key}:"), &format!("{dst}："));
            } else {
                label(out, (x, y, width, h), l.color, key, dst);
            }
            if let (Some(dst), [_, last]) = (term(value.trim()), runs.as_slice()) {
                label(out, *last, l.color, value.trim(), dst);
            } else if key.eq_ignore_ascii_case("status") && (w - n * measured).abs() <= measured / 2
            {
                // A color change alone need not create a word break in
                // "Status:Running". Require ink on both sides and a clear cut.
                if let (Some(dst), [ink]) = (state(&value.to_ascii_lowercase()), runs.as_slice()) {
                    let cut = x + (w * (key.len() as i32 + 1) + n / 2) / n;
                    if ink.0 <= x + measured / 2
                        && ink.0 + ink.2 >= x + w - measured / 2
                        && ink.3 >= h / 2
                        && (y..y + h).all(|b| contrast(pixel(f, cut - 1, b), l.color) <= 54)
                    {
                        label(out, (cut, y, x + w - cut, h), l.color, value, dst);
                    }
                }
            }
            return true;
        }
        if let Some(dst) = term(value.trim()) {
            if let Some(&r) = words(f, l.rect, l.color, cell)
                .last()
                .filter(|r| r.0 > x + cell)
            {
                label(out, r, l.color, value.trim(), dst);
            }
            return true;
        }
        if value.chars().any(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    let before = s.split('(').next().unwrap_or("").trim();
    let source = before.split_whitespace().last().unwrap_or("");
    let prefix = before.strip_suffix(source).unwrap_or("");
    if prefix.chars().any(|c| c.is_alphabetic()) && !(h > cell * 2 && prefix.trim().len() == 1) {
        return false;
    }
    let Some(dst) = term(source) else {
        return false;
    };
    if s == source {
        label(out, l.rect, l.color, source, dst);
        return true;
    }
    let r = if h > cell * 2 {
        (x, y + h - cell * 3 / 2, w, cell * 3 / 2)
    } else {
        l.rect
    };
    let bg = f.color(r);
    let expected = source.len() as i32 * measured;
    let runs = words(f, r, bg, measured);
    // A parenthesized count can be exactly as wide as the label.
    let runs = if s.contains('(') {
        &runs[..runs.len().saturating_sub(1)]
    } else {
        &runs[..]
    };
    if let Some(&bounds) = runs
        .iter()
        .rev()
        .find(|b| (b.2 - expected).abs() < cell && b.3 >= cell / 2)
    {
        label(out, bounds, bg, source, dst);
        return true;
    }
    false
}

fn footer(f: &Frame, l: &Line, cell: i32, out: &mut Vec<Line>) {
    if shortcuts(f, l, cell, false, out) {
        return;
    }
    let n = l.text.chars().count().max(1) as i32;
    let pitch = (l.rect.2 + n / 2) / n;
    if pitch != cell
        && (cell * 3 / 4..=cell * 5 / 4).contains(&pitch)
        && shortcuts(f, l, pitch, false, out)
    {
        return;
    }
    // OCR commonly returns Esc separately from the first command.
    let Some((name, tail)) = l.text.split_once(' ') else {
        return;
    };
    let Some(dst) = term(name) else { return };
    let (x, y, w, h) = l.rect;
    let r = (x, y, w, h.min(cell * 2));
    let bg = f.color(r);
    let parts = words(f, r, bg, cell);
    if parts.len() < 2 || (parts[0].2 - name.len() as i32 * cell).abs() > cell {
        return;
    }
    label(out, parts[0], bg, name, dst);
    let mut rest = l.clone();
    rest.text = tail.into();
    rest.rect = span(&parts[1..]);
    shortcuts(f, &rest, cell, false, out);
}

pub(super) fn extract(
    f: &Frame,
    lines: &mut Vec<Line>,
    read: &mut impl FnMut(Area) -> Option<String>,
) -> Option<Vec<Line>> {
    let (head, band) = grid(lines, f)?;
    let cell = band.step / 2;
    let end = band.top + band.count * band.step;
    let mut out = vec![];
    let bar = lines
        .iter()
        .find(|l| {
            l.rect.1 >= end
                && l.rect.1 - end < 32 * cell
                && l.rect.0 >= head.0 - cell
                && l.rect.0 < band.right
                && KEY.is_match(&l.text)
                && lines
                    .iter()
                    .filter(|other| {
                        (other.rect.1 - l.rect.1).abs() < cell
                            && other.color == l.color
                            && (other.rect.0 - l.rect.0).abs() < 100 * cell
                    })
                    .flat_map(|other| KEY.find_iter(&other.text))
                    .take(3)
                    .count()
                    >= 3
        })
        .map(|l| l.rect);
    let (left, top, right) = panel(f, lines, head, band, bar);
    let buttons = if bar.is_some() {
        button_labels(f, lines, (left, top, right), cell, read, &mut out)
    } else {
        vec![]
    };
    let base = pixel(f, band.left, head.1);
    lines.retain(|l| {
        let (x, y, w, h) = l.rect;
        if message(f, &mut out, band, l) {
            return false;
        }
        // A floating control can obscure most of the shortcut strip. In
        // that case only process known labels close to the log, on the
        // same background. Leave unrelated text for the normal reader.
        if bar.is_none()
            && y < head.1
            && head.1 - y <= 12 * band.step
            && x >= head.0 - cell
            && x + w <= band.right + 24 * cell
            && contrast(l.color, base) < 12
            && h <= 2 * cell
            && (term(l.text.split(['(', ':']).next().unwrap_or("").trim()).is_some())
            && caption(f, l, cell, &mut out)
        {
            return false;
        }
        if x < left - cell || x + w > right + cell {
            return true;
        }
        if bar.is_some_and(|b| (y - b.1).abs() < cell) {
            footer(f, l, cell, &mut out);
            return false;
        }
        if y >= band.top
            && y < end
            && x + w < band.left
            && (h < cell || l.text.matches(':').count() >= 2)
        {
            return false;
        }
        if y < top - 2 * cell && y >= top - 6 * cell && bar.is_some() {
            if l.text
                .to_ascii_lowercase()
                .ends_with("usb wireless auditor")
            {
                let parts = words(f, l.rect, l.color, (h / 3).max(5));
                if parts.len() >= 3 {
                    let mut title = vec![];
                    label(
                        &mut title,
                        span(&parts[parts.len() - 3..]),
                        l.color,
                        "USB Wireless Auditor",
                        "USB 无线审计工具",
                    );
                    style(f, &mut title[0], (h / 2).max(8));
                    out.extend(title);
                    return false;
                }
            }
            return !l.text.eq_ignore_ascii_case("xx");
        }
        if y < top - 2 * cell || y >= end || (bar.is_none() && l.rect != head) {
            return true;
        }
        if buttons
            .iter()
            .any(|&(a, b, c, d)| x < c && x + w > a && y < d && y + h > b)
        {
            return false;
        }
        if caption(f, l, cell, &mut out) {
            return false;
        }
        if literal(&l.text)
            || l.text.eq_ignore_ascii_case("oo")
            || h > cell * 2
            || h < cell / 2
            || w < cell * 2
        {
            return false;
        }
        let mut row = l.clone();
        if l.text.starts_with(['@', '©', '•', '®']) {
            if let Some((_, text)) = l.text.split_once(' ') {
                let parts = words(f, l.rect, l.color, cell);
                if parts.len() > 1 && parts[0].2 < cell * 2 {
                    row.text = text.into();
                    row.rect = span(&parts[1..]);
                }
            }
        }
        out.push(row);
        false
    });
    recover_legend(f, band, read, &mut out);
    out.retain(|l| {
        !l.translated.is_empty()
            || l.cell.is_some()
            || (!literal(&l.text) && !l.text.eq_ignore_ascii_case("eapol"))
    });
    for l in &mut out {
        if l.translated.is_empty() {
            if let Some(dst) = term(&l.text) {
                l.translated = dst.into();
            } else if let Some(dst) = status_text(&l.text) {
                l.translated = dst.into();
            } else if l.cell.is_some_and(|c| c.log.is_some()) {
                // In queue messages "job" refers to a task, not employment.
                let lower = l.text.to_ascii_lowercase();
                if let Some(action) = lower.strip_suffix(" job") {
                    l.translated = match action {
                        "waiting for the next" | "waiting for next" => "等待下一个任务",
                        "waiting for a" => "等待任务",
                        "starting" => "正在启动任务",
                        "running" => "正在执行任务",
                        "canceling" | "cancelling" => "正在取消任务",
                        _ => "",
                    }
                    .into()
                }
            }
        }
        if l.cell.is_none() {
            style(f, l, cell);
        }
    }
    Some(out)
}

fn panel(
    f: &Frame,
    lines: &[Line],
    head: Area,
    band: LogBand,
    bar: Option<Area>,
) -> (i32, i32, i32) {
    let cell = band.step / 2;
    // Follow the solid background of the dashboard rather than assuming it
    // fills the display. Stop at the first window edge or unrelated panel.
    let mut left = head.0;
    let mut right = band.right;
    let mut top = head.1;
    if let Some(anchor_rect) = bar {
        let b = anchor_rect.1;
        // Most terminal bars leave a few solid scanlines above the keys.
        if let Some(anchor) = lines.iter().find(|l| l.rect == anchor_rect) {
            let start = anchor.rect.0;
            let stop = start + anchor.rect.2;
            let bg = f.color((start, b, stop - start, anchor.rect.3.min(2 * cell)));
            for scan in ((b - cell / 2).max(0)..=b).rev() {
                if !(start..stop)
                    .step_by(3)
                    .all(|a| contrast(pixel(f, a, scan), bg) < 12)
                {
                    continue;
                }
                let mut lo = start;
                let mut hi = stop;
                while lo > 0 && contrast(pixel(f, lo - 1, scan), bg) < 12 {
                    lo -= 1;
                }
                while hi < f.area.2 && contrast(pixel(f, hi, scan), bg) < 12 {
                    hi += 1;
                }
                if lo <= head.0 && hi >= right {
                    left = lo;
                    right = hi;
                    break;
                }
            }
        }
        let bg = pixel(f, band.left, head.1);
        // Probe several columns. A button, chart or glyph can obstruct one.
        top = (left..right)
            .step_by((cell * 2) as usize)
            .map(|a| {
                let mut b = head.1;
                while b > 0 && contrast(pixel(f, a, b - 1), bg) < 18 {
                    b -= 1;
                }
                b
            })
            .min()
            .unwrap_or(top);
    }
    (left, top, right)
}
fn button_labels(
    f: &Frame,
    lines: &[Line],
    (left, top, right): (i32, i32, i32),
    cell: i32,
    read: &mut impl FnMut(Area) -> Option<String>,
    out: &mut Vec<Line>,
) -> Vec<Area> {
    // A high-contrast button can be completely absent from sparse OCR.
    // Locate solid color spans beside the first toolbar item and require
    // a second, isolated read before covering any pixels.
    let mut buttons = vec![];
    if let Some(line) = lines.iter().find(|l| {
        l.rect.0 <= left + cell * 3
            && l.rect.1 >= top - cell * 2
            && l.rect.1 < top + cell * 2
            && l.text.split_whitespace().last().and_then(term).is_some()
    }) {
        let y = line.rect.1 + line.rect.3 - cell * 3 / 2;
        if y >= cell && y + cell < f.area.3 {
            let mut a = line.rect.0 + line.rect.2;
            let edge = right.min(a + cell * 48);
            while a < edge && buttons.len() < 4 {
                let bg = pixel(f, a, y);
                let start = a;
                a += 1;
                while a < edge && contrast(pixel(f, a, y), bg) < 14 {
                    a += 1;
                }
                if a - start < cell * 4
                    || contrast(bg, 0) < 110
                    || contrast(bg, 0xffffff) < 95
                    || contrast(bg, 0x808080) < 55
                {
                    continue;
                }
                let lo = start;
                let hi = a;

                let mut t = y;
                let mut d = y;
                while t > 0 && y - t < 2 * cell && contrast(pixel(f, start, t - 1), bg) < 12 {
                    t -= 1;
                }
                while d < f.area.3 && d - y < 2 * cell && contrast(pixel(f, start, d), bg) < 12 {
                    d += 1;
                }
                for r in words(f, (lo, t, hi - lo, d - t), bg, cell) {
                    if r.2 >= cell * 2 && r.3 >= cell && r.3 <= cell * 2 {
                        if let Some(s) = read(r) {
                            if let Some(dst) = term(&s) {
                                label(out, r, bg, &s, dst);
                                buttons.push((lo, t, hi, d));
                            }
                        }
                    }
                }
            }
        }
    }
    buttons
}
fn recover_legend(
    f: &Frame,
    band: LogBand,
    read: &mut impl FnMut(Area) -> Option<String>,
    out: &mut Vec<Line>,
) {
    let cell = band.step / 2;
    // A sparse pass may miss a low-luminance chart legend. Only retry
    // missing slots next to an existing aligned stack, never the plot itself.
    let mut tags: Vec<_> = out
        .iter()
        .filter(|l| {
            l.rect.1 < band.top - band.step
                && l.text.split_whitespace().count() == 1
                && l.rect.2 <= cell * 10
                && l.rect.3 <= cell * 2
        })
        .map(|l| l.rect)
        .collect();
    tags.sort_by_key(|r| r.1);
    for list in tags.windows(3) {
        let edge = list[0].0 + list[0].2;
        if !list.iter().all(|r| (r.0 + r.2 - edge).abs() <= 3)
            || !list
                .windows(2)
                .all(|p| (p[1].1 - p[0].1 - band.step).abs() < cell / 2)
        {
            continue;
        }
        let y = list[2].1 + band.step - 2;
        if y + band.step > band.top
            || y + band.step > f.area.3
            || edge < 10 * cell
            || out
                .iter()
                .any(|l| (l.rect.1 - y).abs() < cell && (l.rect.0 + l.rect.2 - edge).abs() < cell)
        {
            continue;
        }
        let r = (edge - 10 * cell, y, 10 * cell, band.step - 2);
        let bg = f.color(r);
        if let Some(&last) = words(f, r, bg, cell)
            .last()
            .filter(|b| (b.0 + b.2 - edge).abs() < 4 && b.2 >= cell * 3 && b.3 >= cell)
        {
            if let Some(name) = read(last) {
                if let Some(dst) = term(&name).or_else(|| status_text(&name)) {
                    label(out, last, bg, &name, dst);
                }
            }
        }
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(x: i32, y: i32, w: i32, s: &str) -> Line {
        Line {
            rect: (x, y, w, 16),
            height: 16,
            cell: None,
            color: 0,
            text: s.into(),
            translated: String::new(),
        }
    }
    #[test]
    fn bottom_padding_can_be_clipped_but_glyphs_and_header_cannot() {
        let mut lines = vec![item(10, 10, 30, "LOG")];
        for i in 0..5 {
            lines.push(item(106, 31 + i * 22, 208, "File update completed"));
        }
        for (height, top) in [
            (134, None),
            (135, None),
            (136, Some(27)),
            (137, Some(28)),
            (138, Some(29)),
        ] {
            let f = Frame {
                area: (0, 0, 600, height),
                data: vec![0; 600 * height as usize * 4],
            };
            let band = grid(&lines, &f).map(|(_, b)| b);
            assert_eq!(band.map(|b| b.top), top);
            if let Some(b) = band {
                assert_eq!(b.count, 5);
                assert!(b.top - 1 >= 26 && b.top + b.step * b.count - 1 <= height);
            }
        }
    }

    #[test]
    fn short_first_status_needs_four_other_aligned_messages() {
        let f = Frame {
            area: (0, 0, 600, 160),
            data: vec![0; 600 * 160 * 4],
        };
        let mut lines = vec![item(10, 10, 30, "LOG"), item(106, 31, 48, "Ready")];
        for i in 1..5 {
            lines.push(item(106, 31 + i * 22, 208, "File update completed"));
        }
        assert!(grid(&lines[..5], &f).is_none());
        let (_, band) = grid(&lines, &f).unwrap();
        assert_eq!((band.top, band.count), (29, 5));
        lines[1].rect.0 += 12;
        assert_eq!(grid(&lines, &f).unwrap().1.count, 4);
        lines[1] = item(106, 31, 48, "Notes");
        assert_eq!(grid(&lines, &f).unwrap().1.count, 4);
    }

    #[test]
    fn separated_id_and_message_keep_their_own_pixels_in_either_order() {
        let mut f = Frame {
            area: (0, 0, 600, 160),
            data: vec![0; 600 * 160 * 4],
        };
        let mut prefix = vec![item(10, 10, 30, "LOG")];
        for y in [31, 53, 75] {
            prefix.push(item(106, y, 208, "File update completed"));
            f.data[((y * 600 + 116) * 4) as usize] = 200;
        }
        f.data[(97 * 600 + 116) * 4] = 220;
        f.data[(97 * 600 + 166) * 4] = 240;
        let mut pair = [item(106, 97, 40, "ERR7"), item(160, 97, 110, "Running job")];
        for _ in 0..2 {
            let mut lines = prefix.clone();
            lines.extend_from_slice(&pair);
            let result = extract(&f, &mut lines, &mut |_| None).unwrap();
            assert!(lines.is_empty());
            let id = result.iter().find(|l| l.text == "ERR7").unwrap();
            let job = result.iter().find(|l| l.text == "Running job").unwrap();
            assert_eq!((id.rect.0, job.rect.0), (106, 160));
            assert!(id.cell.unwrap().log.is_none());
            assert!(job.cell.unwrap().log.is_some());
            assert_eq!(job.translated, "正在执行任务");
            pair.reverse();
        }
    }

    #[test]
    fn compact_status_keeps_separate_colors_and_a_stable_key() {
        let mut f = Frame {
            area: (0, 0, 160, 40),
            data: vec![0; 160 * 40 * 4],
        };
        let row = item(10, 10, 140, "Status:Running");
        let read = |frame: &Frame, l: &Line| {
            let mut labels = vec![];
            assert!(caption(frame, l, 10, &mut labels));
            for label in &mut labels {
                style(frame, label, 10);
            }
            labels
        };
        assert_eq!(read(&f, &row).len(), 1);
        for y in 10usize..26 {
            for x in (10usize..150).filter(|&x| x % 10 != 9) {
                let i = (y * 160 + x) * 4;
                f.data[i..i + 3].copy_from_slice(if x < 80 {
                    &[0, 134, 134]
                } else {
                    &[134, 134, 0]
                });
            }
        }
        let labels = read(&f, &row);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].translated, "状态");
        assert_eq!(labels[1].translated, "运行中");
        assert_eq!(labels[0].cell.unwrap().ink, 0x008686);
        assert_eq!(labels[1].cell.unwrap().ink, 0x868600);
        let mut changed = f.clone();
        changed.data[(12 * 160 + 80) * 4] = 0;
        assert!(f.matches_line(&changed, &labels[0]));
        assert!(!f.matches_line(&changed, &labels[1]));
        assert_eq!(read(&f, &item(10, 10, 140, "Status:Unknown")).len(), 1);
        f.data[(12 * 160 + 79) * 4] = 220;
        assert_eq!(read(&f, &row).len(), 1);
    }

    #[test]
    fn separate_log_from_timestamps_and_adjacent_panel() {
        let mut f = Frame {
            area: (0, 0, 600, 240),
            data: vec![0; 600 * 240 * 4],
        };
        let mut lines = vec![
            item(10, 10, 30, "LOG"),
            item(451, 31, 123, "Project status"),
        ];
        for i in 0..5 {
            let y = 31 + i * 22;
            lines.push(item(106, y, 208, "File update completed"));
            f.data[((y + 5) * 600 + 115) as usize * 4] = 200;
            lines.push(item(10, y, 80, "11:22:33"));
        }
        let result = extract(&f, &mut lines, &mut |_| None).unwrap();
        assert_eq!(
            result
                .iter()
                .filter(|r| r.cell.unwrap().log.is_some())
                .count(),
            5
        );
        assert_eq!(lines, vec![item(451, 31, 123, "Project status")]);
        assert_eq!(result[0].translated, "日志");
    }
    #[test]
    fn log_with_border_noise_and_nested_rows_keeps_live_labels_without_footer() {
        let mut f = Frame {
            area: (0, 0, 640, 290),
            data: vec![0; 640 * 290 * 4],
        };
        let mut lines = vec![
            item(12, 66, 64, "m~ LOG"),
            item(32, 12, 80, "Status:"),
            item(122, 12, 80, "Disabled"),
            item(330, 12, 130, "Progress: 32%"),
            item(32, 35, 175, "See also: 12 articles"),
        ];
        for i in 0..6 {
            let y = 91 + 25 * i;
            let x = 118 + 32 * (i % 2);
            lines.push(item(18, y, 88, "10:33:44"));
            lines.push(item(x, y, 189, "Running job"));
            f.data[((y * 640 + x) * 4) as usize] = 230;
        }
        let rows = extract(&f, &mut lines, &mut |_| None).unwrap();
        let logs: Vec<_> = rows
            .iter()
            .filter(|l| l.cell.unwrap().log.is_some())
            .collect();
        assert_eq!(logs.len(), 6);
        assert_eq!(logs[0].rect.0, 118);
        assert_eq!(logs[1].rect.0, 150);
        assert!(logs.iter().all(|l| l.translated == "正在执行任务"));
        for name in ["日志", "状态", "已禁用", "进度"] {
            assert!(rows.iter().any(|l| l.translated == name));
        }
        assert_eq!(lines, vec![item(32, 35, 175, "See also: 12 articles")]);
        assert!(!heading("Project LOG"));
        assert!(!entry(&item(12, 60, 155, "12:34:55 queued")));
    }
    #[test]
    fn status_words_and_changing_counts_use_independent_boxes() {
        let mut f = Frame {
            area: (0, 0, 340, 120),
            data: vec![0; 340 * 120 * 4],
        };
        for (x, w) in [(10, 67), (90, 79), (190, 69), (270, 29)] {
            for y in 10..26 {
                for a in x..x + w {
                    f.data[((340 * y + a) * 4) as usize] = 255;
                }
            }
        }
        let mut labels = vec![];
        assert!(caption(
            &f,
            &item(10, 10, 159, "Status: Disabled"),
            12,
            &mut labels
        ));
        assert!(caption(
            &f,
            &item(190, 10, 109, "Clients (8)"),
            12,
            &mut labels
        ));
        assert_eq!(
            labels
                .iter()
                .map(|l| l.translated.as_str())
                .collect::<Vec<_>>(),
            ["状态：", "已禁用", "客户端"]
        );
        assert_eq!(labels[2].rect, (190, 10, 69, 16));
        let mut next = f.clone();
        next.data[(340 * 14 + 285) * 4] = 0;
        next.data[(340 * 14 + 100) * 4] = 0;
        assert!(f.matches_line(&next, &labels[0]));
        assert!(!f.matches_line(&next, &labels[1]));
        assert!(f.matches_line(&next, &labels[2]));
        for (width, text) in [(59, "Clients (9999)"), (69, "Clients (10000)")] {
            for y in 10..26 {
                for a in 270..270 + width {
                    f.data[((340 * y + a) * 4) as usize] = 255;
                }
            }
            assert!(caption(
                &f,
                &item(190, 10, 80 + width, text),
                12,
                &mut labels
            ));
            assert_eq!(labels.last().unwrap(), &labels[2]);
        }
    }
    #[test]
    fn no_dashboard_from_an_article_or_irregular_list() {
        let f = Frame {
            area: (0, 0, 600, 260),
            data: vec![0; 600 * 260 * 4],
        };
        let mut lines = vec![item(10, 10, 30, "Events")];
        for y in [31, 52, 89, 145, 162] {
            lines.push(item(50, y, 240, "News and announcements"));
        }
        assert!(grid(&lines, &f).is_none());
        lines[0].text = "Introduction".into();
        for (i, l) in lines[1..].iter_mut().enumerate() {
            l.rect.1 = 31 + i as i32 * 21;
        }
        assert!(grid(&lines, &f).is_none());
    }
    #[test]
    fn dashboard_power_uses_units_and_keeps_the_reading_visible() {
        let f = Frame {
            area: (0, 0, 300, 120),
            data: vec![0; 300 * 120 * 4],
        };
        for (s, expected) in [
            ("Power: 125 W", "功率"),
            ("Power: 2.5kW", "功率"),
            ("Power: -45 dBm", "信号强度"),
            ("Power: Disabled", "电源"),
            ("Channel: 2", "通道"),
            ("Signal: Ready", "信号"),
        ] {
            let mut labels = vec![];
            let key = s.split_once(':').unwrap().0;
            assert!(caption(
                &f,
                &item(10, 10, s.len() as i32 * 10, s),
                10,
                &mut labels
            ));
            assert_eq!(labels.len(), 1);
            assert_eq!(labels[0].translated, expected);
            assert_eq!(labels[0].rect, (10, 10, key.len() as i32 * 10, 16));
        }
        assert_eq!(network_term("Channel"), Some("信道"));
        assert_eq!(network_term("Power"), Some("信号强度"));
    }
    #[test]
    fn counter_changes_do_not_cover_the_value() {
        let f = Frame {
            area: (0, 0, 600, 240),
            data: vec![0; 600 * 240 * 4],
        };
        let mut labels = vec![];
        for s in ["Clients:1", "Clients:100"] {
            assert!(caption(&f, &item(10, 10, 110, s), 10, &mut labels));
        }
        assert_eq!(labels[0], labels[1]);
        assert_eq!(labels[0].rect, (10, 10, 70, 16));
    }
}
