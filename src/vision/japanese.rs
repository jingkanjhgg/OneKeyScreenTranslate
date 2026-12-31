//! Verify Japanese text against the captured line. A range sign can
//! disappear between digits or be read as the kanji 一.
use super::{Area, Focus, Frame, Line, Reader};

struct Ink {
    x: i32,
    width: i32,
    top: i32,
    low: i32,
    bottom: i32,
}
// Contiguous spans of nonblank columns, with vertical positions relative
// to the tight text bounds.
fn spans(f: &Frame, (x, y, w, h): Area) -> Vec<Ink> {
    let bg = f.color((x, y, w, h)).to_le_bytes();
    let ink = |u: i32, v: i32| {
        let i = ((v * f.area.2 + u) * 4) as usize;
        (0..3).any(|c| f.data[i + 2 - c].abs_diff(bg[c]) > 42)
    };
    let mut glyphs = Vec::new();
    let mut a = x;
    let (mut top, mut low, mut bottom) = (h, 0, 0);
    for u in x..=x + w {
        if let Some(t) = (0..h).find(|&v| u < x + w && ink(u, y + v)) {
            let b = (t..h).rev().find(|&v| ink(u, y + v)).unwrap_or(t);
            top = top.min(t);
            low = low.max(t);
            bottom = bottom.max(b + 1);
        } else {
            if u > a {
                glyphs.push(Ink {
                    x: a,
                    width: u - a,
                    top,
                    low,
                    bottom,
                });
            }
            (a, top, low, bottom) = (u + 1, h, 0, 0);
        }
    }
    glyphs
}

fn wave(f: &Frame, rect: Area) -> bool {
    // Find a short undulating stroke in the middle of the text line,
    // separated from two taller narrow glyphs by blank columns.
    let h = rect.3;
    let digit = |g: &Ink| g.width * 5 >= h && g.width * 4 <= h * 3 && (g.bottom - g.top) * 2 > h;
    spans(f, rect).windows(3).any(|p| {
        let g = &p[1];
        digit(&p[0])
            && digit(&p[2])
            && g.width * 3 >= 2 * h
            && g.width * 4 <= 5 * h
            && g.top * 4 >= h
            && g.bottom * 4 <= 3 * h
            && g.low - g.top >= 2
            && g.bottom - g.top <= h / 3 + 1
    })
}

fn three_dots(f: &Frame, rect: Area) -> bool {
    let glyphs = spans(f, rect);
    let [.., before, a, b, c] = glyphs.as_slice() else {
        return false;
    };
    let h = rect.3;
    (before.bottom - before.top) * 2 > h
        && a.x - (before.x + before.width) <= h / 2
        && (b.x - a.x - (c.x - b.x)).abs() <= 1
        && (c.x - a.x) * 3 <= h * 4
        && [a, b, c].iter().all(|g| {
            g.top * 3 >= h * 2
                && g.width * 4 <= h
                && (g.bottom - g.top) * 4 <= h
                && (g.top - a.top).abs() <= 1
                && (g.bottom - a.bottom).abs() <= 1
                && (g.width - a.width).abs() <= 1
        })
}

fn read(reader: &mut Reader, f: &Frame, rect: Area, mode: Focus) -> Option<String> {
    reader
        .focus_text(f, rect, mode)
        .map(|s| s.split_whitespace().collect())
}

// Sparse recognition can miss short kanji or break one label into unrelated
// syllables. Only revisit a verified column containing multiple known controls.
pub(super) fn recover_controls(
    reader: &mut Reader,
    f: &Frame,
    rects: &[Area],
    out: &mut Vec<Line>,
) {
    let lang = reader.lang;
    let known = |s: &str| crate::translate::japanese_control(s, lang);
    if rects.len() < 3 || out.iter().filter(|l| known(&l.text)).nth(1).is_none() {
        return;
    }
    let mut budget = 2;
    for &r @ (x, y, w, h) in rects {
        if budget == 0 {
            break;
        }
        if w > 9 * h || !(12..=44).contains(&h) {
            continue;
        }
        let mut overlap = out
            .iter()
            .enumerate()
            .filter(|(_, l)| l.rect.1 < y + h && l.rect.1 + l.rect.3 > y);
        let hit = overlap.next();
        if overlap.next().is_some() {
            continue;
        }
        let prior = if let Some((i, l)) = hit {
            let (a, b, c, d) = l.rect;
            if known(&l.text)
                || l.text.chars().any(|v| v.is_ascii_alphanumeric())
                || (a - x).abs() > h / 2
                || (a + c - x - w).abs() > h / 2
                || (b - y).abs() > h / 2
                || (b + d - y - h).abs() > h / 2
            {
                continue;
            }
            Some(i)
        } else {
            None
        };
        budget -= 1;
        let text = if let Some(text) = read(reader, f, r, Focus::Row).filter(|s| known(s)) {
            // Overwriting text or auto-detecting requires a second reading.
            if (prior.is_some() || lang == 0)
                && ![Focus::Native, Focus::Detail, Focus::Wide]
                    .into_iter()
                    .any(|mode| read(reader, f, r, mode).as_deref() == Some(&text))
            {
                continue;
            }
            text
        } else {
            let Some(text) = read(reader, f, r, Focus::Native).filter(|s| known(s)) else {
                continue;
            };
            if read(reader, f, r, Focus::Detail).as_deref() != Some(&text) {
                continue;
            }
            text
        };
        let fresh = Line {
            rect: r,
            text,
            translated: String::new(),
            height: h,
            color: f.color(r),
            cell: None,
        };
        if let Some(i) = prior {
            out[i] = fresh;
        } else {
            out.push(fresh);
        }
    }
    out.sort_by_key(|l| (l.rect.1, l.rect.0));
}

fn same_line(a: &str, b: &str) -> bool {
    let normalize = |c| match c {
        '？' => '?',
        '！' => '!',
        v => v,
    };
    a.chars().map(normalize).eq(b.chars().map(normalize))
}

fn one_kanji_change(a: &str, b: &str) -> bool {
    let kanji = |c| {
        matches!(c, '一'..='龿')
            && !"一二三四五六七八九十百千万億兆零上下左右前後未不無有".contains(c)
    };
    if a.chars().count() != b.chars().count() {
        return false;
    }
    let mut diff = a.chars().zip(b.chars()).filter(|(x, y)| x != y);
    diff.next().is_some_and(|(x, y)| kanji(x) && kanji(y)) && diff.next().is_none()
}

// A dakuten and the circle on its unvoiced counterpart can be segmented
// as two adjacent kana from the same group (ハバパ through ホボポ).
fn doubled_mark(text: &str) -> Option<String> {
    let mut prev = None;
    for (i, c) in text.char_indices() {
        if let Some((j, p)) = prev {
            if matches!(c, 'ハ'..='ポ')
                && matches!(p, 'ハ'..='ポ')
                && c != p
                && (c as u32 - 'ハ' as u32) / 3 == (p as u32 - 'ハ' as u32) / 3
            {
                let mut single = text.to_owned();
                single.replace_range(j..i, "");
                return Some(single);
            }
        }
        prev = Some((i, c));
    }
    None
}

// One visually similar character in a word. These are candidates only:
// keep the original unless two full-line rereads agree, digits included.
fn word_candidate(s: &str) -> Option<String> {
    let (from, to) = if s.contains("隆る") || s.contains("隆りる") || s.contains("隆って") {
        ("隆", "降")
    } else if s.contains("宮業時間") || s.contains("宮業を") {
        ("宮業", "営業")
    } else if s.contains("富業時間") || s.contains("富業を") {
        ("富業", "営業")
    } else if s.contains("雨が放って") || s.contains("雪が放って") {
        ("が放って", "が降って")
    } else if s.contains("プラウザ") {
        ("プラウザ", "ブラウザ")
    } else {
        return None;
    };
    (s.matches(from).count() == 1).then(|| s.replacen(from, to, 1))
}

fn ambiguous_shortcut(text: &str) -> Option<(&str, String)> {
    let (keys, _) = text.split_once(['を', 'で'])?;
    let (prefix, key) = keys.rsplit_once('+')?;
    let modifier = match prefix {
        "Ctrl" | "Alt" | "Shift" | "Ctrl+Shift" => prefix,
        "AIt" | "』lt" => "Alt",
        "CtrlI" | "CtrI" => "Ctrl",
        _ => return None,
    };
    // Probe only single-key lookalikes. A literal number will still
    // require both engines to confirm the letter before it can change.
    let letter = match key {
        "$" | "3" | "5" | "8" | "8S" | "S$" => "S",
        x if modifier != prefix && x.len() == 1 && x.as_bytes()[0].is_ascii_uppercase() => x,
        _ => return None,
    };
    Some((keys, format!("{modifier}+{letter}")))
}

fn shortcut_agrees(s: &str, expected: &str) -> bool {
    s == expected
        || (s.strip_prefix("CtrI+") == expected.strip_prefix("Ctrl+") && s.starts_with("CtrI+"))
}

// Read only the shortcut, delimited by the first full-height kana.
// A loaded Latin reader can veto a proposed change. Never start it here.
fn confirms_shortcut(
    reader: &mut Reader,
    f: &Frame,
    rect: Area,
    original: &str,
    expected: &str,
    whole: &str,
) -> bool {
    let changes_number = original.bytes().any(|b| b.is_ascii_digit());
    if changes_number && !matches!(reader.backup.get(), Some(Some(_))) {
        return false;
    }
    let (x, y, w, h) = rect;
    let strokes = spans(f, rect);
    let Some(pair) = strokes.windows(2).find(|pair| {
        let g = &pair[1];
        let d = g.x - x;
        d > 2 * h
            && d <= 10 * h
            && d <= w / 2
            && g.width * 3 >= 2 * h
            && (g.bottom - g.top) * 4 >= 3 * h
    }) else {
        return false;
    };
    let end = pair[0].x - x + pair[0].width;
    let mut matches = 0;
    if let Some((s, score)) = reader
        .backup
        .get()
        .and_then(Option::as_ref)
        .and_then(|net| net.lock().ok()?.recognize(f, (x, y, end, h)))
        .filter(|(_, score)| *score >= 0.85)
    {
        if !shortcut_agrees(&s.split_whitespace().collect::<String>(), expected) {
            return false;
        }
        if score >= 0.94 {
            matches = 1;
        }
    }
    if changes_number && matches == 0 {
        return false;
    }
    let clip = (x, y, pair[1].x - x, h);
    // Row and Hangul (high contrast) coincide above 24 px.
    for mode in [
        Focus::Row,
        Focus::Native,
        Focus::Wide,
        Focus::Handle,
        Focus::Hangul,
    ] {
        if h > 24 && matches!(mode, Focus::Handle | Focus::Hangul) {
            continue;
        }
        if let Some(s) = read(reader, f, clip, mode) {
            if s == original {
                return false;
            }
            if shortcut_agrees(&s, expected) {
                matches += 1;
                if matches == 2 {
                    return true;
                }
            }
        }
    }
    // A full-height crop can segment the modifier differently. Recheck
    // the complete line if one crop confirmed it and the key is unchanged.
    matches == 1
        && !changes_number
        && !original.contains('$')
        && h <= 24
        && read(reader, f, rect, Focus::Hangul)
            .is_some_and(|v| same_line(&v, &whole.replacen(original, expected, 1)))
}

pub(super) fn verify(
    reader: &mut Reader,
    f: &Frame,
    line: &mut Line,
    budget: &mut usize,
    weak: bool,
) {
    let (x, y, w, h) = line.rect;
    if *budget == 0
        || !(12..=48).contains(&h)
        || w > 1280
        || !(weak
            || line.text.contains(['隆', '宮', '富', 'プ', '放'])
            || line.text.ends_with('中')
            || line.text.chars().any(|c| c.is_ascii_digit())
            || line.text.contains("(に")
            || line.text.contains("、、")
            || line.text.contains(['$', '+'])
            || line.text.ends_with(['.', '…'])
            || line
                .text
                .chars()
                .filter(|c| matches!(c, 'ハ'..='ポ'))
                .nth(1)
                .is_some())
    {
        return;
    }
    let kana = line.text.chars().any(|c| matches!(c, 'ぁ'..='ヺ'));
    if !kana && reader.lang != 2 {
        return;
    }
    let s = line.text.split_whitespace().collect::<String>();
    let tight = || {
        f.ink_bounds((x - 2, y - 2, w + 4, h + 4))
            .unwrap_or(line.rect)
    };
    if s.ends_with(['.', '…', '中']) {
        let stem = s.trim_end_matches(['.', '…']);
        if stem.ends_with('中') && !matches!(&s[stem.len()..], "..." | "…") {
            let corrected = format!("{stem}...");
            if crate::translate::japanese_control(&corrected, reader.lang) {
                // A trailing mark can fall outside the OCR box. Include a
                // narrow margin, but only accept three distinct low dots.
                let (a, b, c, d) = tight();
                let width = (c + d).min(f.area.2 - a);
                if three_dots(f, (a, b, width, d)) {
                    line.text = corrected;
                }
            }
        }
        return;
    }
    if !kana {
        return;
    }
    if s.bytes().any(|c| c.is_ascii_alphabetic()) {
        if let Some((original, expected)) = ambiguous_shortcut(&s) {
            let rect = tight();
            *budget -= 1;
            // If the shortcut crop fails, allow two full-line readings for
            // a modifier typo, or three for a duplicated currency symbol.
            // Never relax numeric-key or Latin-reader checks here.
            let full_agreement = |reader: &mut Reader| {
                if matches!(reader.backup.get(), Some(Some(_)))
                    || rect.3 > 24
                    || original.bytes().any(|b| b.is_ascii_digit())
                {
                    return false;
                }
                let modes = if original.ends_with("+$") && s.matches('$').count() == 1 {
                    [Focus::Row, Focus::Handle, Focus::Detail].as_slice()
                } else if original.ends_with("+S$") && s.matches('$').count() == 1 {
                    [Focus::Native, Focus::Detail, Focus::Hangul].as_slice()
                } else if !original.contains('$') {
                    [Focus::Native, Focus::Row].as_slice()
                } else {
                    return false;
                };
                let candidate = s.replacen(original, &expected, 1);
                modes.iter().all(|&mode| {
                    read(reader, f, rect, mode).is_some_and(|v| same_line(&v, &candidate))
                })
            };
            if confirms_shortcut(reader, f, rect, original, &expected, &s) || full_agreement(reader)
            {
                line.text = s.replacen(original, &expected, 1);
            }
        }
        return;
    }
    let mut digits = s.match_indices(|c: char| c.is_ascii_digit());
    let (a, b) = (digits.next(), digits.next());
    let rect = tight();
    if let (Some((i, _)), Some((j, _)), None) = (a, b, digits.next()) {
        let gap = &s[i + 1..j];
        if matches!(gap, "~" | "～" | "一" | "…" | "て" | "") && wave(f, rect) {
            let mut range = s.clone();
            range.replace_range(i + 1..j, "〜");
            // For two adjacent digits, require another independent reading
            // to locate the separator and agree with every other character.
            if gap.is_empty() {
                *budget -= 1;
                if ![Focus::Native, Focus::Row].into_iter().any(|mode| {
                    read(reader, f, rect, mode)
                        .is_some_and(|v| v.replace(['-', '～', '~', '–'], "〜") == range)
                }) {
                    return;
                }
            }
            line.text = range;
            return;
        }
    }
    // Never supply a digit or price separator on the strength of context.
    // Two separate image passes must agree on the entire corrected string.
    let mut check_contrast = false;
    let candidate = if s.contains("(に") && !s.contains(')') && s.matches('(').count() == 1 {
        s.replace("(に", "に")
    } else if s.contains("、、") && s.matches('、').count() == 2 {
        s.replace("、、", "、")
    } else if s.contains(']')
        && !s.contains('[')
        && s.matches(']').count() == 1
        && s.chars().any(|c| c.is_ascii_digit())
    {
        s.replace(']', "1")
    } else if s.contains('円')
        && s.split_once('.').is_some_and(|(prefix, tail)| {
            prefix.ends_with(|c: char| c.is_ascii_digit())
                && tail
                    .split_once('円')
                    .is_some_and(|(d, _)| d.len() == 3 && d.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        s.replacen('.', ",", 1)
    } else if let Some(word) = word_candidate(&s) {
        check_contrast = true;
        word
    } else if let Some(single) = doubled_mark(&s)
        .filter(|v| s.chars().count() >= 8 || crate::translate::japanese_control(v, reader.lang))
    {
        single
    } else if weak && s.chars().count() >= 8 {
        // Only a single non-numeric kanji may change. Require two full
        // readings, including all surrounding characters, to agree.
        *budget -= 1;
        if let Some(other) = read(reader, f, rect, Focus::Row)
            .filter(|v| one_kanji_change(&s, v) && word_candidate(v).is_none())
        {
            if [Focus::Native, Focus::Detail, Focus::Handle]
                .into_iter()
                .any(|mode| read(reader, f, rect, mode).as_deref() == Some(&other))
            {
                line.text = other;
            }
        }
        return;
    } else {
        return;
    };
    *budget -= 1;
    // For larger glyphs Handle and Native have identical input, as do
    // Hangul and Row. The extra contrast pass is only for confusable words.
    if [
        Focus::Native,
        Focus::Row,
        Focus::Detail,
        Focus::Handle,
        Focus::Hangul,
    ]
    .into_iter()
    .filter(|&mode| match mode {
        Focus::Handle => rect.3 <= 24,
        Focus::Hangul => rect.3 <= 24 && check_contrast,
        _ => true,
    })
    .filter(|&mode| read(reader, f, rect, mode).is_some_and(|v| same_line(&v, &candidate)))
    .nth(1)
    .is_some()
    {
        line.text = candidate;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcut_probe_is_limited_to_one_key_before_a_particle() {
        assert_eq!(
            ambiguous_shortcut("Ctrl+5を押す"),
            Some(("Ctrl+5", "Ctrl+S".into()))
        );
        assert_eq!(
            ambiguous_shortcut("Alt+$で検索"),
            Some(("Alt+$", "Alt+S".into()))
        );
        assert_eq!(
            ambiguous_shortcut("AIt+Qで検索"),
            Some(("AIt+Q", "Alt+Q".into()))
        );
        assert!(shortcut_agrees("CtrI+S", "Ctrl+S"));
        assert!(!shortcut_agrees("Ctrl+5", "Ctrl+S"));
        assert!(!shortcut_agrees("CtrI+5", "Ctrl+S"));
        for s in [
            "5を押す",
            "Ctrl+15を押す",
            "Ctrl+5",
            "Ctrl+5円で買う",
            "Ctrl+Sを押す",
            "Ctrl+5+8を押す",
            "Ctrl+5に変更",
        ] {
            assert_eq!(ambiguous_shortcut(s), None);
        }
    }
    #[test]
    fn second_read_cannot_edit_digits_or_multiple_characters() {
        assert!(same_line("終了しますか？", "終了しますか?"));
        assert!(!same_line("10日", "11日"));
        assert!(one_kanji_change("富業時間", "営業時間"));
        assert_eq!(doubled_mark("プブラウザー").as_deref(), Some("ブラウザー"));
        assert_eq!(doubled_mark("パパ"), None);
        assert_eq!(doubled_mark("ハピネス"), None);
        for (a, b) in [
            ("一台", "二台"),
            ("100円", "110円"),
            ("左側", "右側"),
            ("発車", "到着"),
            ("確認", "未確認"),
            ("ありません", "あります"),
        ] {
            assert!(!one_kanji_change(a, b));
        }
    }
    #[test]
    fn similar_kanji_and_kana_are_checked_in_context() {
        for (a, b) in [
            ("雨が隆る", "雨が降る"),
            ("電車を隆りる", "電車を降りる"),
            ("宮業時間は9時から", "営業時間は9時から"),
            ("プラウザで開く", "ブラウザで開く"),
        ] {
            assert_eq!(word_candidate(a).as_deref(), Some(b));
        }
        for a in [
            "富士山",
            "高橋隆さん",
            "神宮",
            "プレビュー",
            "雨が降る",
            "隆る隆る",
        ] {
            assert_eq!(word_candidate(a), None);
        }
    }
    #[test]
    fn ellipsis_has_three_aligned_marks_after_a_full_height_character() {
        for n in 1..=4 {
            let mut f = Frame {
                area: (0, 0, 64, 28),
                data: vec![255; 64 * 28 * 4],
            };
            for y in 4..24 {
                for x in 4..15 {
                    f.data[4 * (y * 64 + x)] = 0;
                }
            }
            for j in 0..n {
                for y in 19..22 {
                    for x in 22 + 7 * j..25 + 7 * j {
                        f.data[4 * (y * 64 + x)] = 0;
                    }
                }
            }
            assert_eq!(three_dots(&f, (4, 4, 55, 20)), n == 3);
        }
    }
    #[test]
    fn a_wave_requires_a_bend_and_tall_glyphs_on_both_sides() {
        let rect = (4, 4, 40, 20);
        for (curved, two_digits, expect) in [
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            let mut f = Frame {
                area: (0, 0, 48, 28),
                data: vec![255; 48 * 28 * 4],
            };
            let mut mark = |x: usize, y: usize| {
                let i = 4 * (y * 48 + x);
                f.data[i..i + 3].fill(0);
            };
            for y in 6..22 {
                for x in 4..12 {
                    mark(x, y);
                    if two_digits {
                        mark(x + 32, y);
                    }
                }
            }
            for x in 15..33 {
                let y = if curved { 12 + (x - 15) / 5 } else { 13 };
                mark(x, y);
                mark(x, y + 1);
            }
            assert_eq!(wave(&f, rect), expect);
        }
    }
}
