use super::{overlap, Area, Focus, Frame, Line, Reader};
use crate::translate;
use std::sync::LazyLock;
static DEFAULT: LazyLock<crate::config::Config> = LazyLock::new(Default::default);

// A solid shape has broad, flat runs across several rows. Antialiased
// letters and gaps between separate glyphs break these runs.
fn solid_shape(f: &Frame, (x, y, w, h): Area, bg: u32, run: i32, colored: bool) -> bool {
    let bg = bg.to_le_bytes();
    let mut rows = 0;
    for v in y..y + h {
        let mut start = x;
        for u in x..x + w {
            let i = ((v * f.area.2 + u) * 4) as usize;
            let p = &f.data[i..i + 3];
            if u > x && p != &f.data[i - 4..i - 1] {
                start = u;
            }
            if u + 1 - start == run
                && (0..3).any(|c| p[2 - c].abs_diff(bg[c]) > 42)
                && (!colored || p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) >= 56)
            {
                rows += 1;
                break;
            }
        }
    }
    rows * 3 >= h
}

// Icons at the beginning of a search field, title or list sometimes become
// an extra letter. Require a separate glyph, a substantial blank run and a
// title-like continuation. Trim the rectangle as well as the text.
fn icon_glyph(s: &str) -> bool {
    s.chars().count() == 1 && s.starts_with(|c| matches!(c, '가'..='힣' | 'ぁ'..='ヺ'))
}

pub(super) fn possible_english_button(text: &str) -> bool {
    text.split_once(' ').is_some_and(|(first, tail)| {
        icon_glyph(first)
            && tail.len() <= 48
            && tail.is_ascii()
            && tail.starts_with(|c: char| c.is_ascii_uppercase())
            && translate::foreign(tail, 1)
    })
}

fn without_icon(f: &Frame, line: &Line, confirm: impl FnOnce(Area, &str) -> bool) -> Option<Line> {
    let (first, tail) = line.text.split_once(' ')?;
    let familiar = matches!(first, "@" | "®" | "Q" | "Q," | "e" | "~");
    let symbol = icon_glyph(first);
    let digit = first.len() == 1 && first.as_bytes()[0].is_ascii_digit();
    let bars = (2..=3).contains(&first.len())
        && first.contains(['l', 'i'])
        && first.chars().all(|c| matches!(c, 'I' | 'l' | 'i' | '|'));
    if !(familiar || symbol || digit || bars || matches!(first, "(o)" | "(O)"))
        || !tail.starts_with(|c: char| c.is_ascii_uppercase())
        || (!symbol && !tail.contains(' '))
    {
        return None;
    }
    let (x, y, w, h) = line.rect;
    if !(9..=64).contains(&h) || w < h * 3 {
        return None;
    }
    let bg = line.color.to_le_bytes();
    let mut blank = 0;
    let mut ink = 0;
    for col in x..x + w.min(3 * h) {
        let dark = (y..y + h).any(|v| {
            let i = ((v * f.area.2 + col) * 4) as usize;
            (0..3).any(|c| f.data[i + 2 - c].abs_diff(bg[c]) > 42)
        });
        if !dark {
            blank += 1;
            continue;
        }
        if ink >= h / 4 && blank * (if familiar { 2 } else { 4 }) >= h {
            let rect = f.ink_bounds((col, y, x + w - col, h))?;
            if rect.3 < 6 || rect.2 < rect.3 * 2 {
                return None;
            }
            if !familiar {
                let icon = f.ink_bounds((x, y, col - blank - x, h))?;
                // Keep numeral and abbreviation prefixes unless a much taller
                // colored graphic precedes an independently confirmed label.
                let distinct = if symbol {
                    icon.2 * 4 >= icon.3 * 5 && icon.3 > rect.3
                } else {
                    icon.3 * 2 >= rect.3 * 3 && icon.2 * 3 >= icon.3 * 2
                };
                let run = (icon.3 / if digit { 3 } else { 5 }).max(4);
                if !distinct
                    || blank * 2 < rect.3
                    || !solid_shape(f, icon, line.color, run, !symbol)
                    || !confirm(rect, tail)
                {
                    return None;
                }
            }
            return Some(Line {
                rect,
                text: tail.to_owned(),
                height: rect.3,
                color: f.color(rect),
                ..line.clone()
            });
        }
        ink += 1;
        blank = 0;
    }
    None
}

pub(super) fn graphic(f: &Frame, line: &Line) -> bool {
    let s = &line.text;
    let (_, _, w, h) = line.rect;
    if (14..=60).contains(&h)
        && w <= 2 * h
        && w >= h
        && (2..=3).contains(&s.len())
        && s.bytes().all(|c| c.is_ascii_uppercase())
    {
        // Short acronyms inside a coloured disk are often a misread icon.
        // Only request verification when the fill has long solid runs.
        // The OCR box can lie inside the disk. Sample its surroundings
        // instead of treating the fill as the background.
        let surroundings = f.color((line.rect.0, line.rect.1 - h / 2, w, h * 2));
        return solid_shape(f, line.rect, surroundings, (w / 3).max(6), true);
    }
    (9..=64).contains(&h)
        && w <= 3 * h
        && s.chars().count() <= 6
        && (s.contains("ーー")
            || (w * 2 <= 3 * h
                && s.contains(' ')
                && s.chars().any(|c| c.is_ascii_digit())
                && s.chars().any(|c| matches!(c, '가'..='힣' | 'ぁ'..='ヺ'))))
        && solid_shape(f, line.rect, line.color, (w + 1) / 2, false)
}

// A segmented progress bar can read as a long series of letters. Require
// repeated, broad, identical solid runs across three interior rows.
fn segmented_bar(f: &Frame, (x, y, w, h): Area) -> bool {
    if !(4..=26).contains(&h) || w < h * 16 {
        return false;
    }
    let center = (y + h / 2) * f.area.2 + x;
    let gap = (h / 4 * f.area.2) as usize * 4;
    let mut count = 0;
    let mut width = 0;
    let mut last = None;
    let mut run = 0;
    for col in 0..w {
        let i = (center + col) as usize * 4;
        let pixel = &f.data[i..i + 3];
        if pixel != &f.data[i - gap..i - gap + 3] || pixel != &f.data[i + gap..i + gap + 3] {
            last = None;
            run = 0;
            continue;
        }
        if last != Some(pixel) {
            last = Some(pixel);
            run = 0;
        }
        run += 1;
        if run == h * 2 {
            count += 1;
            width += run;
        } else if run > h * 2 {
            width += 1;
        }
    }
    count >= 5 && width * 2 >= w
}

// A row of solid progress segments can consume more than a page of text
// in the multilingual recognizer. Remove only the verified solid shapes
// from the OCR buffer, leaving the original image and adjacent labels intact.
pub(super) fn hide_graphics(f: &Frame, gray: &mut [u8]) {
    let (_, _, w, h) = f.area;
    if w < 160 || h < 12 || i64::from(w) * i64::from(h) > 2_500_000 {
        return;
    }
    let w = w as usize;
    let h = h as usize;
    for y in (3..h - 2).step_by(4) {
        let row = &f.data[4 * y * w..4 * (y + 1) * w];
        let (mut x, mut first, mut end, mut width, mut count) = (0, 0, 0, 0, 0);
        for next in 1..=w {
            if next < w && row[next * 4..next * 4 + 3] == row[next * 4 - 4..next * 4 - 1] {
                continue;
            }
            let span = next - x;
            if (10..=144).contains(&span) {
                if (18..=64).contains(&span) && x > 0 && next < w {
                    clear_grid_icon(f, gray, y, x, span);
                }
                if span != width || !(1..=12).contains(&(x - end)) {
                    if count >= 5 {
                        clear_meter(f, gray, y, first, end, width);
                    }
                    first = x;
                    width = span;
                    count = 0;
                }
                count += 1;
                end = next;
            }
            x = next;
        }
        if count >= 5 {
            clear_meter(f, gray, y, first, end, width);
        }
    }
}

// The four uniform tiles of a launcher icon can generate several spurious
// words. Verify the entire square, including its border, before ignoring it.
fn clear_grid_icon(f: &Frame, gray: &mut [u8], y: usize, left: usize, side: usize) {
    let w = f.area.2 as usize;
    let h = f.area.3 as usize;
    let pixel = |x: usize, y: usize| &f.data[4 * (y * w + x)..4 * (y * w + x) + 3];
    let fill = pixel(left, y);
    let bg = pixel(left - 1, y);
    if fill[0].max(fill[1]).max(fill[2]) - fill[0].min(fill[1]).min(fill[2]) < 56
        || pixel(left + side, y) != bg
    {
        return;
    }
    let mid = left + side / 2;
    let mut top = y;
    while top > 0 && y - top < side && pixel(mid, top - 1) == fill {
        top -= 1;
    }
    if top == 0
        || top + side >= h
        || pixel(mid, top + side) != bg
        || pixel(mid, top + side - 1) != fill
    {
        return;
    }
    // Find the inset and tile size along the diagonal. Only a centered
    // two-by-two grid with a visible gap qualifies.
    let color = |i| pixel(left + i, top + i);
    let Some(inset) = (side / 6..side / 3 + 1).find(|&i| color(i) == bg) else {
        return;
    };
    let Some(end) = (inset + 1..=side / 2).find(|&i| color(i) == fill) else {
        return;
    };
    if end - inset < 3 || end * 2 >= side || side - end * 2 > side / 5 {
        return;
    }
    let tile = |i: usize| (inset..end).contains(&i.min(side - 1 - i));
    for x in left - 1..=left + side {
        if pixel(x, top - 1) != bg || pixel(x, top + side) != bg {
            return;
        }
    }
    for v in 0..side {
        if pixel(left - 1, top + v) != bg || pixel(left + side, top + v) != bg {
            return;
        }
        let mut corner = 0;
        if v.min(side - 1 - v) < side / 5 {
            while corner < side / 5 && pixel(left + corner, top + v) == bg {
                corner += 1;
            }
        }
        for u in 0..side {
            let cutout = u.min(side - 1 - u) < corner || tile(u) && tile(v);
            if pixel(left + u, top + v) != if cutout { bg } else { fill } {
                return;
            }
        }
    }
    let base = gray[y * w + left - 1];
    for v in top..top + side {
        gray[v * w + left..v * w + left + side].fill(base);
    }
}

fn clear_meter(f: &Frame, gray: &mut [u8], y: usize, left: usize, right: usize, span: usize) {
    let w = f.area.2 as usize;
    let h = f.area.3 as usize;
    let pixel = |x: usize, y: usize| &f.data[4 * (y * w + x)..4 * (y * w + x) + 3];
    let x = left + span / 2;
    let fg = pixel(x, y);
    let (mut top, mut bottom) = (y, y + 1);
    while top > 0 && y - top < 26 && pixel(x, top - 1) == fg {
        top -= 1;
    }
    while bottom < h && bottom - y < 26 && pixel(x, bottom) == fg {
        bottom += 1;
    }
    let height = bottom - top;
    if top == 0 || bottom == h || !(4..=26).contains(&height) || span < 2 * height {
        return;
    }
    let mid = top + height / 2;
    let mut start = left;
    let mut end = right;
    while start > 0 && left - start < height && pixel(start - 1, mid) == fg {
        start -= 1;
    }
    while end < w && end - right < height && pixel(end, mid) == pixel(right - 1, mid) {
        end += 1;
    }
    let rect = (
        start as i32,
        top as i32,
        (end - start) as i32,
        height as i32,
    );
    if !segmented_bar(f, rect) {
        return;
    }
    let bg = pixel(start, top - 1);
    // Every column must be a flat fill (possibly rounded at the ends)
    // on a continuous background. Reject signs, digits and overlays.
    for u in start..end {
        let color = pixel(u, mid);
        if pixel(u, top - 1) != bg || pixel(u, bottom) != bg {
            return;
        }
        for v in top..bottom {
            let p = pixel(u, v);
            if p != bg && p != color {
                return;
            }
        }
    }
    let fill = gray[(top - 1) * w + start];
    for v in top..bottom {
        gray[v * w + start..v * w + end].fill(fill);
    }
}

pub(super) fn filter_icons(reader: &mut Reader, f: &Frame, lines: &mut Vec<Line>) {
    let mut budget = 6;
    lines.retain_mut(|line| {
        if segmented_bar(f, line.rect) {
            return false;
        }
        if let Some(label) = without_icon(f, line, |rect, tail| {
            [Focus::Native, Focus::Handle].into_iter().any(|mode| {
                if budget == 0 {
                    return false;
                }
                budget -= 1;
                reader.focus_text(f, rect, mode).as_deref() == Some(tail)
            })
        }) {
            *line = label;
            return true;
        }
        let s = &line.text;
        // In English mode a mixed-script candidate is only admitted if
        // without_icon above confirmed the geometry and reread the label.
        if reader.lang == 1 && !translate::foreign(s, 1) {
            return false;
        }
        let (_, _, w, h) = line.rect;
        if budget > 0 && graphic(f, line) {
            budget -= 1;
            return reader.focus_text(f, line.rect, Focus::Native).as_deref() == Some(s.as_str());
        }
        // Recheck a few isolated, widely spaced glyphs before overlaying
        // shapes or window controls. Do not discard normal small acronyms.
        if budget == 0
            || !s.is_ascii()
            || s.len() > 7
            || w < 36
            || translate::VALUES.find(s).is_some_and(|v| {
                v.start() == 0 || v.as_str().bytes().any(|c| c.is_ascii_alphabetic())
            })
        {
            return true;
        }
        let letters = s.bytes().filter(u8::is_ascii_alphabetic).count() as i32;
        if letters > 3
            || (w * 4 <= letters * h * 5 && (h < 40 || !s.contains(' ')))
            || translate::known(s, &DEFAULT).is_some()
        {
            return true;
        }
        budget -= 1;
        reader.focus_text(f, line.rect, Focus::Native).as_deref() == Some(s.as_str())
    });
}

// Sparse page mode can drop entire buttons, including their labels. Look for
// wide runs of a single background color above or below the lettering. Both
// sides must end together and the ink must be isolated inside the control.
fn labels(f: &Frame) -> Vec<Area> {
    let (_, _, width, height) = f.area;
    let mut result = Vec::new();
    if width < 44 || height < 20 {
        return result;
    }
    let pixel = |x: i32, y: i32| {
        let i = ((y * width + x) * 4) as usize;
        &f.data[i..i + 3]
    };
    for y in (3..height - 3).step_by(5) {
        let mut x = 0;
        while x < width - 40 {
            let start = x;
            let bg = pixel(start, y);
            x += 1;
            while x < width && pixel(x, y) == bg {
                x += 1;
            }
            let w = x - start;
            if !(42..=620).contains(&w) || start == 0 || x == width {
                continue;
            }
            let inside = |v| pixel(start + 6, v) == bg && pixel(x - 7, v) == bg;
            let mut top = y;
            while top > 0 && y - top <= 14 && inside(top - 1) {
                top -= 1;
            }
            if top == 0 || y - top > 14 {
                continue;
            }
            let mut bottom = y + 1;
            while bottom < height && bottom - top <= 200 && inside(bottom) {
                bottom += 1;
            }
            let h = bottom - top;
            if !(20..=200).contains(&h) || bottom == height || w * 2 < h * 3 || w > h * 14 {
                continue;
            }
            let rect = (start, top, w, h);
            if result
                .iter()
                .any(|&r: &Area| overlap(rect, r) > 0 && r.3 < h)
            {
                continue;
            }
            let margin = (h / 7).clamp(3, 12);
            let mut inner = (start + margin, top + margin, w - 2 * margin, h - 2 * margin);
            // For a taller card, require a thumbnail on the left followed
            // by a clear vertical gap and a single line of text.
            if h > 100 {
                let Some((a, _, _, d)) = f.ink_bounds(inner) else {
                    continue;
                };
                if d < h / 2 || a > start + w / 4 {
                    continue;
                }
                let Some(gap) = (a + h / 4..(a + h).min(start + w / 2)).find(|&u| {
                    (inner.1..inner.1 + inner.3)
                        .step_by(2)
                        .all(|v| pixel(u, v) == bg && pixel(u + 4, v) == bg)
                }) else {
                    continue;
                };
                inner.2 -= gap - inner.0;
                inner.0 = gap;
            }
            let Some(ink @ (a, b, c, d)) = f.ink_bounds(inner) else {
                continue;
            };
            if a <= inner.0
                || b <= inner.1
                || a + c >= x - margin
                || b + d >= bottom - margin
                || d < 8
                || d * 5 < h.min(60)
                || d * 3 > h * 2
                || c < d
                || c > d * 25
                || (a * 2 + c - start - x).abs() > w / 3
                || (b * 2 + d - top - bottom).abs() > h / 3
            {
                continue;
            }
            // Prefer a smaller nested control to a dialog footer spanning
            // multiple actions.
            result.retain(|&other| overlap(other, ink) == 0);
            result.push(ink);
            if result.len() >= 48 {
                return result;
            }
        }
    }
    result
}

fn is_label(text: &str, lang: usize) -> bool {
    if text.chars().count() > 48 || !translate::foreign(text, lang) {
        return false;
    }
    if text.contains('/') {
        return translate::is_slash_phrase(text.trim());
    }
    !translate::verbatim(text)
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " -'’&!?…".contains(c))
}

fn read_label(reader: &mut Reader, f: &Frame, rect: Area) -> Option<Line> {
    let text = reader.focus_text(f, rect, Focus::Native)?;
    // Decorative shapes are not labels. Check the same reading at a
    // second scale, or require a recognized, complete UI command.
    if !is_label(&text, reader.lang)
        || (!translate::known(&text, &DEFAULT).is_some_and(|v| translate::chinese(&v) && v != text)
            && reader.focus_row(f, rect).as_deref() != Some(text.as_str()))
    {
        return None;
    }
    Some(Line {
        rect,
        text,
        translated: String::new(),
        cell: None,
        color: f.color(rect),
        height: rect.3,
    })
}

// A single sparse reading can cover the full height of two adjacent
// buttons. Require both labels to be much shorter than that reading.
fn merged_buttons(line: &Line, labels: &[Area]) -> Option<[Area; 2]> {
    let (_, y, _, h) = line.rect;
    if !(20..=100).contains(&h)
        || !line.text.contains(' ')
        || !line
            .text
            .bytes()
            .all(|c| c.is_ascii_alphabetic() || c == b' ')
        || !line.text.bytes().any(|c| c.is_ascii_lowercase())
    {
        return None;
    }
    let mut hits = labels
        .iter()
        .copied()
        .filter(|&r| overlap(line.rect, r) > 0);
    let mut pair = [hits.next()?, hits.next()?];
    pair.sort_by_key(|r| r.0);
    let [a, b] = pair;
    (hits.next().is_none()
        && b.0 - a.0 - a.2 >= 2 * a.3.max(b.3)
        && (a.1 - b.1).abs() <= a.3.min(b.3) / 3
        && pair.iter().all(|&r| {
            r.3 * 2 <= h
                && (2 * (r.1 - y) + r.3 - h).abs() <= h / 3
                && overlap(line.rect, r) == r.2 * r.3
        }))
    .then_some(pair)
}

pub(super) fn recover(reader: &mut Reader, f: &Frame, lines: &mut Vec<Line>) {
    let mut budget = 8;
    let candidates = labels(f);
    for i in 0..lines.len() {
        if budget < 2 || candidates.len() < 2 {
            break;
        }
        let Some([a, b]) = merged_buttons(&lines[i], &candidates) else {
            continue;
        };
        if lines
            .iter()
            .enumerate()
            .any(|(j, l)| i != j && (overlap(l.rect, a) > 0 || overlap(l.rect, b) > 0))
        {
            continue;
        }
        budget -= 2;
        if let (Some(left), Some(right)) = (read_label(reader, f, a), read_label(reader, f, b)) {
            if left.text.len() + right.text.len() > lines[i].text.len() {
                lines[i] = left;
                lines.push(right);
            }
        }
    }
    for rect in candidates {
        if budget == 0 {
            break;
        }
        if lines.iter().any(|l| overlap(l.rect, rect) > 0) {
            continue;
        }
        budget -= 1;
        if let Some(label) = read_label(reader, f, rect) {
            lines.push(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(rect: Area, text: &str) -> Line {
        Line {
            rect,
            text: text.into(),
            translated: String::new(),
            height: rect.3,
            color: 0xffffff,
            cell: None,
        }
    }

    fn fill(f: &mut Frame, (x, y, w, h): Area, color: [u8; 4]) {
        for row in y..y + h {
            let i = ((row * f.area.2 + x) * 4) as usize;
            for p in f.data[i..i + w as usize * 4].chunks_exact_mut(4) {
                p.copy_from_slice(&color);
            }
        }
    }

    #[test]
    fn ignore_verified_grids_without_losing_text_or_touching_source() {
        let mut f = Frame {
            area: (0, 0, 200, 64),
            data: vec![255; 200 * 64 * 4],
        };
        let blue = [232, 120, 26, 255];
        fill(&mut f, (9, 8, 32, 32), blue);
        for x in [17, 26] {
            for y in [16, 25] {
                fill(&mut f, (x, y, 7, 7), [255; 4]);
            }
        }
        fill(&mut f, (43, 10, 3, 23), [0; 4]);
        let raster = |f: &Frame| f.data.chunks_exact(4).map(|p| p[1]).collect::<Vec<_>>();
        let mut gray = raster(&f);
        let original = f.data.clone();
        hide_graphics(&f, &mut gray);
        assert_eq!(f.data, original);
        assert!(gray
            .chunks_exact(200)
            .all(|row| row[..43].iter().all(|&v| v == 255)));
        assert_eq!(gray[10 * 200 + 43], 0);
        // A stroke joining two blocks invalidates the shape.
        fill(&mut f, (23, 22, 1, 6), [255; 4]);
        let mut protected = raster(&f);
        hide_graphics(&f, &mut protected);
        assert_eq!(protected, raster(&f));
    }

    #[test]
    fn recoverable_labels_allow_known_slash_pairs_but_reject_paths() {
        for label in ["Yes/No", "Play/Pause", "ON/OFF", "Save & Close"] {
            assert!(is_label(label, 1), "{label}");
        }
        for path in [
            "src/main.rs",
            "Docs/User Guide",
            "assets/icons",
            "Play/Pause.txt",
            "main.rs",
        ] {
            assert!(!is_label(path, 1), "{path}");
        }
        assert!(!is_label("Yes/No", 2));
    }

    #[test]
    fn leading_letters_require_a_gap_and_a_label() {
        let mut f = Frame {
            area: (0, 0, 180, 40),
            data: vec![255; 180 * 40 * 4],
        };
        let mut l = sample((8, 10, 134, 18), "Q Find a book");
        fill(&mut f, (8, 10, 16, 18), [0; 4]);
        fill(&mut f, (38, 10, 104, 18), [0; 4]);
        let label = without_icon(&f, &l, |_, _| false).unwrap();
        assert_eq!(label.rect, (38, 10, 104, 18));
        assert_eq!(label.text, "Find a book");
        for s in [
            "I Found a book",
            "Q is a letter",
            "@user Click this",
            "e mail settings",
            "8 New messages",
            "III Annual Conference",
            "AI Image Editor",
        ] {
            l.text = s.to_owned();
            assert!(without_icon(&f, &l, |_, _| true).is_none());
        }
        l.text = "Q Find a book".into();
        f.data[(10 * 180 + 24) * 4..(10 * 180 + 38) * 4].fill(0);
        assert!(without_icon(&f, &l, |_, _| true).is_none());
    }

    #[test]
    fn ambiguous_prefix_needs_a_graphic_and_a_matching_read() {
        let mut f = Frame {
            area: (0, 0, 180, 48),
            data: vec![255; 180 * 48 * 4],
        };
        let title = (40, 16, 100, 14);
        fill(&mut f, title, [0; 4]);
        let icon = (8, 10, 20, 26);
        fill(&mut f, icon, [0; 4]);
        let mut l = sample((8, 8, 132, 30), "8 Unread messages");
        assert!(without_icon(&f, &l, |_, _| true).is_none());
        fill(&mut f, icon, [220, 75, 25, 255]);
        for first in ["8", "(o)", "Ili"] {
            l.text = format!("{first} Unread messages");
            assert!(without_icon(&f, &l, |_, _| false).is_none());
            let out = without_icon(&f, &l, |r, s| r == title && s == "Unread messages").unwrap();
            assert_eq!(out.rect, title);
            assert_eq!(out.text, "Unread messages");
        }
        fill(&mut f, icon, [255; 4]);
        fill(&mut f, (8, 14, 24, 18), [0; 4]);
        l.text = "제 Back".into();
        assert!(possible_english_button(&l.text));
        for s in [
            "제",
            "제목 Back",
            "メ 保存",
            "제 4",
            "ト X",
            "제 Back 한국어",
        ] {
            assert!(!possible_english_button(s));
        }
        assert!(without_icon(&f, &l, |_, _| false).is_none());
        assert!(without_icon(&f, &l, |_, s| s == "Back").is_some());
    }

    #[test]
    fn progress_segments_require_broad_solid_blocks() {
        let mut f = Frame {
            area: (0, 0, 320, 48),
            data: vec![255; 320 * 48 * 4],
        };
        let r = (10, 12, 290, 10);
        assert!(!segmented_bar(&f, r));
        for x in (10..290).step_by(30) {
            fill(&mut f, (x, 12, 26, 10), [105, 47, 10, 255]);
        }
        assert!(segmented_bar(&f, r));
        let original = f.data.clone();
        let mut gray: Vec<_> = f.data.chunks_exact(4).map(|p| p[1]).collect();
        hide_graphics(&f, &mut gray);
        assert!(gray.iter().all(|&v| v == 255));
        assert_eq!(f.data, original);
        // A label or tick overlaid on the segments must not be painted out.
        fill(&mut f, (142, 13, 1, 6), [0, 0, 0, 255]);
        let mut protected: Vec<_> = f.data.chunks_exact(4).map(|p| p[1]).collect();
        hide_graphics(&f, &mut protected);
        assert_eq!(protected[15 * 320 + 142], 0);
        f.data = original;
        for x in (10..290).step_by(8) {
            fill(&mut f, (x, 12, 2, 10), [255; 4]);
        }
        assert!(!segmented_bar(&f, r));
    }
    #[test]
    fn isolated_shapes_require_solid_ink_across_multiple_rows() {
        let mut f = Frame {
            area: (0, 0, 120, 60),
            data: vec![255; 120 * 60 * 4],
        };
        let short = sample((10, 8, 36, 24), "AB");
        assert!(!graphic(&f, &short));
        fill(&mut f, short.rect, [40, 90, 213, 255]);
        assert!(graphic(&f, &short));
        assert!(!graphic(&f, &sample(short.rect, "ABC1")));
        f.data.fill(255);
        for l in [
            sample((8, 8, 16, 14), "ト 3"),
            sample((8, 8, 104, 40), "ーーアー"),
        ] {
            fill(&mut f, l.rect, [0; 4]);
            assert!(graphic(&f, &l));
            assert!(!graphic(&f, &sample(l.rect, "CPU 3")));
            fill(&mut f, (8 + l.rect.2 / 2 - 1, 8, 2, l.rect.3), [255; 4]);
            assert!(!graphic(&f, &l));
        }
    }

    #[test]
    fn merged_reading_must_enclose_exactly_two_aligned_labels() {
        let pair = [(52, 38, 42, 12), (158, 38, 90, 13)];
        let line = sample((20, 23, 250, 42), "D eon");
        assert_eq!(merged_buttons(&line, &pair), Some(pair));
        assert!(merged_buttons(&line, &pair[..1]).is_none());
        assert!(merged_buttons(&line, &[pair[0], pair[1], (115, 38, 25, 12)]).is_none());
        assert!(merged_buttons(&line, &[pair[0], (158, 48, 90, 13)]).is_none());
        assert!(merged_buttons(&sample((20, 38, 250, 13), "Save draft"), &pair).is_none());
        for s in ["CPU RAM", "4 New files", "src/main.rs"] {
            assert!(merged_buttons(&sample(line.rect, s), &pair).is_none());
        }
    }

    #[test]
    fn requires_separate_ink_inside_a_button_not_its_border() {
        let mut f = Frame {
            area: (0, 0, 240, 96),
            data: vec![255; 240 * 96 * 4],
        };
        fill(&mut f, (30, 25, 180, 44), [60; 4]);
        assert!(labels(&f).is_empty());
        fill(&mut f, (80, 39, 80, 16), [240; 4]);
        assert_eq!(labels(&f), vec![(80, 39, 80, 16)]);
        fill(&mut f, (30, 39, 80, 16), [240; 4]);
        assert!(labels(&f).is_empty());
    }
}
